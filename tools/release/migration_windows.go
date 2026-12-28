//go:build migration

package main

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
	"golang.org/x/sys/windows/svc/mgr"
)

const operation = "migration"
const heading = "从 RustDesk 迁移到 RustDeskRev"

func migrationTargetAllowed(existing bool) error {
	if existing {
		return errors.New("已安装 RustDeskRev，请使用原安装渠道更新，不要重新迁移")
	}
	return nil
}

func selectTarget(request string) (string, string, bool, error) {
	if request != "" {
		return "", "", false, errors.New("迁移自动保留原安装盘和父目录")
	}
	source, err := location(uninstall + legacy)
	if err != nil || source == "" {
		return "", "", false, errors.New("未找到标准的 RustDesk x64 EXE 安装记录")
	}
	if err = checkLocal(filepath.Join(source, legacy+".exe")); err != nil {
		return "", "", false, err
	}
	if err = verifyDirectory(filepath.Dir(source), false, true); err != nil {
		return "", "", false, err
	}
	if info, e := os.Stat(filepath.Join(source, legacy+".exe")); e != nil || !info.Mode().IsRegular() {
		return "", "", false, errors.New("未找到原版可执行文件")
	}
	reg, err := registry.OpenKey(registry.LOCAL_MACHINE, uninstall+legacy, registry.READ|registry.WOW64_64KEY)
	if err != nil {
		return "", "", false, err
	}
	defer reg.Close()
	if v, _, e := reg.GetIntegerValue("WindowsInstaller"); e == nil && v != 0 {
		return "", "", false, errors.New("请先核对 MSI 安装状态")
	}
	v, _, e := reg.GetStringValue("DisplayVersion")
	if e != nil || !(strings.HasPrefix(v, "1.4.") || strings.HasPrefix(v, "1.5.")) {
		return "", "", false, errors.New("本工具支持 RustDesk 1.4.x 和 1.5.x 的 EXE 安装")
	}
	target, existing, err := resolveTarget(filepath.Join(filepath.Dir(source), product))
	if err != nil {
		return "", "", false, err
	}
	if err = migrationTargetAllowed(existing); err != nil {
		return "", "", false, err
	}
	if inside(target, source) || inside(source, target) {
		return "", "", false, errors.New("原版与新版目录重叠")
	}
	return target, source, existing, nil
}
func inspectLegacy(m *mgr.Mgr, j *Journal) error {
	var err error
	j.LegacyStamp, err = treeStamp(j.Original)
	if err != nil {
		return err
	}
	j.Legacy, err = serviceInfo(m, legacy, filepath.Join(j.Original, legacy+".exe"))
	if err != nil {
		return err
	}
	// Reject a missing identity or a stale test route before stopping either service.
	profiles, err := migrationLocations(j)
	if err != nil {
		return err
	}
	for _, p := range profiles {
		if err := previewProfile(p); err != nil {
			return fmt.Errorf("%s: %w", p.kind, err)
		}
	}
	return nil
}

// Read both sides before interrupting any service. Re-read on shutdown so
// the backup includes changes made while the confirmation was open.
func previewProfile(p profileLocation) error {
	original, err := readProfile(p.src, legacy)
	if err != nil {
		return err
	}
	current, err := readProfile(p.dst, product)
	if err != nil {
		return err
	}
	_, err = prepareProfile(original, current, p.required)
	return err
}
func stopLegacy(m *mgr.Mgr, j *Journal) error {
	return stopInstalled(m, legacy, filepath.Join(j.Original, legacy+".exe"), true)
}
func restoreLegacy(m *mgr.Mgr, j *Journal) error {
	if !j.Legacy.Installed {
		return nil
	}
	return setService(m, legacy, j.Legacy)
}
func desired(j *Journal, _ bool) Service {
	want := j.Legacy
	want.Image = filepath.Join(j.Target, executable)
	return want
}

func backupProgram(path, dest string) error {
	root, err := os.OpenRoot(path)
	if err != nil {
		return err
	}
	defer root.Close()
	var total int64
	files := 0
	err = fs.WalkDir(root.FS(), ".", func(rel string, e fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if rel == "." {
			return nil
		}
		if !filepath.IsLocal(filepath.FromSlash(rel)) || checkLocal(filepath.Join(path, rel)) != nil {
			return errors.New("原程序目录包含链接或异常路径")
		}
		if e.IsDir() {
			return nil
		}
		info, err := e.Info()
		if err != nil || !info.Mode().IsRegular() {
			return errors.New("原程序目录包含非普通文件")
		}
		total += info.Size()
		files++
		if total > 1<<30 || files > 10000 {
			return errors.New("原程序目录异常大，未继续迁移")
		}
		return nil
	})
	if err != nil {
		return err
	}
	return os.CopyFS(dest, root.FS())
}

func prepareLegacy(j *Journal) error {
	recovery, err := stateRoot(true)
	if err != nil {
		return err
	}
	backup := filepath.Join(recovery, j.ID)
	if err = createSafeDirectory(backup, true); err != nil {
		return err
	}
	if err = backupProgram(j.Original, filepath.Join(backup, "original")); err != nil {
		return fmt.Errorf("无法备份原版程序 %w", err)
	}
	if err = verifyStamp(filepath.Join(backup, "original"), j.LegacyStamp); err != nil {
		return err
	}
	profiles, err := migrationLocations(j)
	if err != nil {
		return err
	}
	for _, p := range profiles {
		src, dst := p.src, p.dst
		for _, path := range []string{src, dst} {
			if err = checkLocal(path); err != nil {
				return err
			}
		}
		old, err := readProfile(src, legacy)
		if err != nil {
			return err
		}
		rev, err := readProfile(dst, product)
		if err != nil {
			return err
		}
		if len(old) == 0 && !p.required {
			// Do not let a leftover HK4 user profile shadow the imported service.
			old = profile{}
		}
		next, err := prepareProfile(old, rev, p.required)
		if err != nil {
			return fmt.Errorf("%s: %w", p.kind, err)
		}
		for label, data := range map[string]profile{legacy: old, product: rev} {
			dir := filepath.Join(backup, p.kind+"-"+label)
			if err = createSafeDirectory(dir, true); err != nil {
				return err
			}
			if err = writeProfile(dir, label, data); err != nil {
				return err
			}
		}
		if err = os.MkdirAll(filepath.Dir(dst), 0700); err != nil {
			return err
		}
		c, err := plan(dst, j.ID, false)
		if err != nil {
			return err
		}
		if err = os.Mkdir(c.Staged, 0700); err != nil {
			return err
		}
		if err = writeProfile(c.Staged, product, next); err != nil {
			return err
		}
		j.Changes = append(j.Changes, c)
	}
	for _, key := range []*windows.KNOWNFOLDERID{windows.FOLDERID_CommonStartup, windows.FOLDERID_Startup} {
		dir, err := known(key)
		if err != nil {
			return err
		}
		for _, name := range []string{legacy + " Tray.lnk", legacy + ".lnk"} {
			if err = addLink(j, recovery, filepath.Join(dir, name), "", true); err != nil {
				return err
			}
		}
	}
	return nil
}
