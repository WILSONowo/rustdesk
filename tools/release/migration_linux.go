//go:build migration

// Run as the desktop user after installing the Rev package and closing both clients.
// ./rustdeskrev-migrate --dry-run | --apply [--switch-service] | --rollback
package main

import (
	"bytes"
	"context"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"
)

func moveVacant(src, dst string) error { return os.Rename(src, dst) }

func singleFile(f *os.File) bool {
	var st syscall.Stat_t
	return syscall.Fstat(int(f.Fd()), &st) == nil && st.Nlink == 1 && st.Uid == uint32(os.Geteuid())
}

func checkLocal(p string) error {
	if !filepath.IsAbs(p) || filepath.Clean(p) != p || p == "/" {
		return errors.New("expected an absolute private configuration path")
	}
	for d := p; d != "/"; d = filepath.Dir(d) {
		info, err := os.Lstat(d)
		if os.IsNotExist(err) {
			continue
		}
		if err != nil || info.Mode()&os.ModeSymlink != 0 {
			return errors.New("unsafe configuration path")
		}
	}
	return nil
}

func inactive() error {
	entries, err := os.ReadDir("/proc")
	if err != nil {
		return err
	}
	for _, e := range entries {
		if _, err := strconv.Atoi(e.Name()); err != nil {
			continue
		}
		name, err := os.ReadFile(filepath.Join("/proc", e.Name(), "comm"))
		if err != nil {
			continue
		}
		switch strings.TrimSpace(strings.ToLower(string(name))) {
		case "rustdesk", "rustdeskrev":
			return errors.New("close both desktop clients and services first")
		}
	}
	return nil
}

func system(action, unit string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 45*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, "/usr/bin/systemctl", action, unit+".service")
	cmd.Env = []string{"PATH=/usr/bin:/bin", "LANG=C", "SYSTEMD_PAGER="}
	data, err := cmd.Output()
	return string(bytes.TrimSpace(data)), err
}
func serviceStatus(unit string) (Service, error) {
	status, err := system("is-enabled", unit)
	if status == "not-found" {
		return Service{}, nil
	}
	if status != "enabled" && status != "disabled" {
		return Service{}, fmt.Errorf("cannot safely change %s service (%s): %v", unit, status, err)
	}
	active, _ := system("is-active", unit)
	if active != "active" && active != "inactive" && active != "failed" {
		return Service{}, errors.New("service not in a stable state")
	}
	s := Service{Installed: true, Running: active == "active"}
	if status == "enabled" {
		s.Start = 1
	}
	return s, nil
}
func configure(unit string, want Service) error {
	if !want.Installed {
		return nil
	}
	current, err := serviceStatus(unit)
	if err != nil {
		return err
	}
	if current.Running && !want.Running {
		if _, err = system("stop", unit); err != nil {
			return err
		}
	}
	if current.Start != want.Start {
		action := "disable"
		if want.Start == 1 {
			action = "enable"
		}
		if _, err = system(action, unit); err != nil {
			return err
		}
	}
	if !current.Running && want.Running {
		if _, err = system("start", unit); err != nil {
			return err
		}
	}
	actual, err := serviceStatus(unit)
	if err != nil || actual != want {
		return fmt.Errorf("could not verify %s service", unit)
	}
	return nil
}

func restoreLinux(dir string, j *Journal) error {
	if err := j.validateRestore(); err != nil {
		return err
	}
	if j.Before.Installed {
		if err := configure("rustdeskrev", Service{Installed: true}); err != nil {
			return err
		}
	}
	if len(j.Changes) > 0 {
		if err := inactive(); err != nil {
			return err
		}
		if err := j.restoreFiles(); err != nil {
			return err
		}
	}
	if err := configure("rustdesk", j.Legacy); err != nil {
		return err
	}
	if err := configure("rustdeskrev", j.Before); err != nil {
		return err
	}
	return saveRecord(dir, j.ID+".restored", j)
}

func applyLinux(base, dir string, j *Journal) error {
	if j.Legacy.Installed {
		if err := configure("rustdesk", Service{Installed: true}); err != nil {
			return err
		}
	}
	if j.Before.Installed {
		if err := configure("rustdeskrev", Service{Installed: true}); err != nil {
			return err
		}
	}
	if err := inactive(); err != nil {
		return err
	}
	original, err := readProfile(filepath.Join(base, "rustdesk"), legacy)
	if err != nil {
		return err
	}
	current, err := readProfile(j.Target, product)
	if err != nil {
		return err
	}
	next, err := prepareProfile(original, current, true)
	if err != nil {
		return err
	}
	backup := filepath.Join(dir, j.ID+".source")
	if err = os.Mkdir(backup, 0700); err != nil {
		return err
	}
	if err = writeProfile(backup, legacy, original); err != nil {
		return err
	}
	c, err := plan(j.Target, j.ID, false)
	if err != nil {
		return err
	}
	if err = os.Mkdir(c.Staged, 0700); err != nil {
		return err
	}
	if err = writeProfile(c.Staged, product, next); err != nil {
		return err
	}
	j.Changes = []Change{c}
	if err = saveRecord(dir, "active.json", j); err != nil {
		return err
	}
	if err = c.apply(); err != nil {
		return err
	}
	if j.Before.Installed {
		desired := j.Legacy
		desired.Installed = true
		if err = configure("rustdeskrev", desired); err != nil {
			return err
		}
	}
	if err := verifyImported(backup, j.Target); err != nil {
		return err
	}
	return saveRecord(dir, j.ID+".complete", j)
}

func runLinux(apply, rollback, services bool) error {
	if os.Geteuid() == 0 && os.Getenv("SUDO_USER") != "" {
		return errors.New("run as the desktop user, without sudo")
	}
	base, err := os.UserConfigDir()
	if err != nil {
		return err
	}
	if err = checkLocal(base); err != nil {
		return err
	}
	st, err := os.Stat(base)
	if err != nil || st.Sys().(*syscall.Stat_t).Uid != uint32(os.Geteuid()) || st.Mode().Perm()&0022 != 0 {
		return errors.New("configuration parent must be owned by this account and not writable by others")
	}
	target := filepath.Join(base, "rustdeskrev")
	dir := filepath.Join(base, "rustdeskrev-migration")
	if err := checkLocal(dir); err != nil {
		return err
	}
	if !apply && !rollback {
		old, e := readProfile(filepath.Join(base, "rustdesk"), legacy)
		if e != nil {
			return e
		}
		current, e := readProfile(target, product)
		if e != nil {
			return e
		}
		_, e = prepareProfile(old, current, true)
		if e == nil {
			fmt.Println("Profiles verified. Dry run only. No files or services changed.")
		}
		return e
	}
	if err = os.MkdirAll(dir, 0700); err != nil {
		return err
	}
	st, err = os.Stat(dir)
	if err != nil || st.Mode().Perm()&0077 != 0 || st.Sys().(*syscall.Stat_t).Uid != uint32(os.Geteuid()) {
		return errors.New("expected private migration directory")
	}
	f, err := os.Open(dir)
	if err != nil {
		return err
	}
	defer f.Close()
	if err = syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		return err
	}
	previous, err := readRecord(dir, "active.json")
	if err != nil && !os.IsNotExist(err) {
		return err
	}
	if previous.ID != "" {
		if previous.Target != target || previous.Kind != "migration" || len(previous.Changes) > 1 {
			return errors.New("invalid recovery target")
		}
		for _, c := range previous.Changes {
			if c.Live != target || c.Staged != target+".new-"+previous.ID || c.Saved != target+".old-"+previous.ID || c.Displaced != target+".reverted-"+previous.ID {
				return errors.New("invalid rollback paths")
			}
		}
		restored, err := exists(filepath.Join(dir, previous.ID+".restored"))
		if err != nil {
			return err
		}
		if !restored {
			if rollback {
				return restoreLinux(dir, &previous)
			}
			return errors.New("migration already attempted, use --rollback to restore or upgrade normally")
		}
	}
	if rollback {
		return errors.New("nothing pending to restore")
	}
	j := Journal{ID: newID(), Version: version, Kind: "migration", Target: target}
	if _, e := os.Stat("/run/systemd/system"); e == nil {
		old, err := serviceStatus("rustdesk")
		if err != nil {
			return err
		}
		rev, err := serviceStatus("rustdeskrev")
		if err != nil {
			return err
		}
		if services {
			if !rev.Installed {
				return errors.New("install the RustDeskRev package first")
			}
			j.Before, j.Legacy = rev, old
		} else if old.Start == 1 || old.Running || rev.Running {
			return errors.New("systemd service active or enabled; use --switch-service or stop it manually")
		}
	} else if services {
		return errors.New("systemd unavailable")
	}
	if err = saveRecord(dir, "active.json", &j); err != nil {
		return err
	}
	if err = applyLinux(base, dir, &j); err != nil {
		if recovery := restoreLinux(dir, &j); recovery != nil {
			return fmt.Errorf("failed: %w, recovery incomplete: %v", err, recovery)
		}
		return fmt.Errorf("rolled back: %w", err)
	}
	return nil
}
func main() {
	apply := flag.Bool("apply", false, "migrate after closing both clients")
	rollback := flag.Bool("rollback", false, "restore the previous Rev profile and service state")
	dry := flag.Bool("dry-run", false, "validate source configuration without changes")
	services := flag.Bool("switch-service", false, "switch systemd service alongside the user profile (requires authorization)")
	flag.Parse()
	if flag.NArg() != 0 || *apply && *rollback || *dry && (*apply || *rollback) || *services && !*apply {
		flag.Usage()
		os.Exit(2)
	}
	if err := runLinux(*apply, *rollback, *services); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	if *apply || *rollback {
		fmt.Println("Completed. Previous files retained for recovery.")
	}
}
