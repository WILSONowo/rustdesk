// Shared Setup and MSI readiness policy. Logs contain stages and durations only.
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/pelletier/go-toml/v2"
	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc/mgr"
)

func phase(dir, id, event string, at time.Time) {
	path := filepath.Join(dir, id+".health")
	if checkLocal(path) != nil {
		return
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0600)
	if err == nil {
		defer f.Close()
		if singleFile(f) {
			fmt.Fprintf(f, "%s %dms\n", event, time.Since(at).Milliseconds())
		}
	}
}

type intent struct {
	known, off, enabled bool
	stamp               string
}

func readTOML(path string, out any) error {
	if e := checkLocal(path); e != nil {
		return e
	}
	f, e := os.Open(path)
	if e != nil {
		return e
	}
	defer f.Close()
	if !singleFile(f) {
		return errors.New("unsafe service profile")
	}
	b, e := io.ReadAll(io.LimitReader(f, 8<<20+1))
	if e != nil || len(b) > 8<<20 || toml.Unmarshal(b, out) != nil {
		return errors.New("invalid service profile")
	}
	return nil
}
func servicePolicy(root string) (intent, error) {
	var result intent
	for _, path := range []string{`ServiceProfiles\LocalService\AppData\Roaming`, `System32\config\systemprofile\AppData\Roaming`} {
		dir := filepath.Join(root, path, product, "config")
		var id struct {
			ID      string    `toml:"id"`
			Encoded string    `toml:"enc_id"`
			Pair    [][]uint8 `toml:"key_pair"`
		}
		err := readTOML(filepath.Join(dir, product+".toml"), &id)
		if errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err != nil || result.known || len(id.Pair) != 2 || len(id.Pair[1]) != 32 || len(id.Pair[0]) != 64 || id.ID == "" && id.Encoded == "" {
			return intent{}, errors.New("无法唯一确认服务配置，已保留现状")
		}
		var cfg struct {
			Options map[string]string `toml:"options"`
		}
		if err = readTOML(filepath.Join(dir, product+"2.toml"), &cfg); err != nil {
			return intent{}, errors.New("无法读取服务设置")
		}
		sum := sha256.Sum256(id.Pair[1])
		result.stamp = hex.EncodeToString(sum[:])
		result.known = true
		stop := cfg.Options["stop-service"]
		result.off = stop == "Y" || cfg.Options["outgoing-only"] == "Y"
		result.enabled = stop == "N" && !result.off
	}
	return result, nil
}
func planned(s Service, i intent) Service {
	if !s.Installed || s.Start == mgr.StartDisabled || i.off {
		s.Running = false
	} else if i.known && i.enabled && s.Start == mgr.StartAutomatic {
		s.Running = true
	}
	return s
}
func snapshotResume(j *Journal, want Service, existing bool) error {
	r := &RestorePlan{Wanted: want}
	exe := filepath.Join(j.Target, executable)
	if existing {
		var err error
		r.Desktops, _, err = processes(exe)
		if err != nil {
			return err
		}
		if j.Before.Installed && j.Original == "" {
			win, err := windows.GetWindowsDirectory()
			if err != nil {
				return err
			}
			i, err := servicePolicy(win)
			if err != nil {
				return err
			}
			if !i.known && j.Before.Running {
				return errors.New("无法确认服务身份，保留当前安装")
			}
			r.Wanted = planned(want, i)
			r.Identity = i.stamp
		}
	}
	j.Resume = r
	return nil
}

const readyOnline = "registered"
const readyWaiting = "waiting-registration"
const readyFailed = "ipc-unavailable"

type stability struct{ online, local int }

func (s *stability) observe(code int, server bool) string {
	if !server || code != 16 && code != 17 {
		s.local = 0
		s.online = 0
		return readyFailed
	}
	s.local++
	if code == 16 {
		s.online++
	} else {
		s.online = 0
	}
	if s.online >= 2 {
		return readyOnline
	}
	if s.local >= 3 {
		return readyWaiting
	}
	return readyFailed
}
func waitReady(exe string, strict bool) string {
	at := time.Now()
	var state stability
	for time.Since(at) < 45*time.Second {
		_, server, e := processes(exe)
		status := state.observe(probe(exe), e == nil && server)
		if status == readyOnline {
			return status
		}
		if !strict && status == readyWaiting && time.Since(at) > 15*time.Second {
			return status
		}
		time.Sleep(time.Second)
	}
	return readyFailed
}
func restoreBackground(dir string, m *mgr.Mgr, j *Journal, want Service, strict bool) (string, error) {
	at := time.Now()
	if want.Installed {
		if !strings.EqualFold(want.Image, filepath.Join(j.Target, executable)) || protected(j.Target, false) != nil {
			return "", errors.New("无效的服务目录")
		}
		if _, err := serviceInfo(m, product, want.Image); err != nil {
			return "", err
		}
	}
	if j.Resume != nil && j.Resume.Identity != "" && want.Installed {
		win, err := windows.GetWindowsDirectory()
		if err != nil {
			return "", err
		}
		i, err := servicePolicy(win)
		if err != nil || i.stamp != j.Resume.Identity {
			return "", errors.New("服务身份校验失败")
		}
		if i.off {
			want.Running = false
		}
	}
	if want.Start == mgr.StartDisabled {
		want.Running = false
	}
	for attempt := 0; attempt < 2; attempt++ {
		if attempt > 0 {
			phase(dir, j.ID, "retry-service", at)
			if err := stopInstalled(m, product, want.Image, false); err != nil {
				return "", err
			}
		}
		if err := setService(m, product, want); err != nil {
			if !want.Running {
				return "", err
			}
			continue
		}
		if !want.Running {
			actual, e := serviceInfo(m, product, filepath.Join(j.Target, executable))
			if e != nil || actual.Running || actual.Installed != want.Installed || want.Installed && actual.Start != want.Start {
				return "", errors.New("停止状态未恢复")
			}
			phase(dir, j.ID, "stopped", at)
			return "stopped", nil
		}
		phase(dir, j.ID, "service-started", at)
		status := waitReady(want.Image, strict)
		phase(dir, j.ID, status, at)
		if status != readyFailed {
			info, err := serviceInfo(m, product, want.Image)
			if err == nil && info.Running && info.Start == want.Start {
				return status, nil
			}
		}
	}
	return readyFailed, errors.New("服务或被控进程未能恢复")
}
func restoreUI(dir string, j *Journal) bool {
	if j.Resume == nil || len(j.Resume.Desktops) == 0 {
		return true
	}
	at := time.Now()
	exe := filepath.Join(j.Target, executable)
	if protected(j.Target, false) != nil {
		return false
	}
	ok := true
	for _, d := range j.Resume.Desktops {
		if !launchDesktop(dir, j.ID, exe, d) {
			ok = false
		}
	}
	if ok {
		phase(dir, j.ID, "desktop-restored", at)
	} else {
		phase(dir, j.ID, "desktop-incomplete", at)
	}
	return ok
}

func pendingDesktop(dir, id string) bool {
	path := filepath.Join(dir, id+".health")
	if checkLocal(path) != nil {
		return false
	}
	f, err := os.Open(path)
	if err != nil {
		return false
	}
	defer f.Close()
	if !singleFile(f) {
		return false
	}
	b, err := io.ReadAll(io.LimitReader(f, 65537))
	if err != nil || len(b) > 65536 {
		return false
	}
	pending := false
	for _, line := range strings.Split(string(b), "\n") {
		if strings.HasPrefix(line, "desktop-incomplete ") {
			pending = true
		}
		if strings.HasPrefix(line, "desktop-restored ") {
			pending = false
		}
	}
	return pending
}
