//go:build nativeguard && !migration && !msirecovery

// Recovery actions for the Rust installer. Build with go build -tags nativeguard.
// No archive, installation entry point, command line forwarding or network.
package main

import (
	"errors"
	"fmt"
	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
	"golang.org/x/sys/windows/svc/mgr"
	"os"
	"path/filepath"
	"strings"
	"time"
)

const pending = "native-pending.json"
const latest = "native-latest.json"

func main() {
	if len(os.Args) != 3 || nativeAction(os.Args[1], os.Args[2]) != nil {
		os.Exit(1)
	}
}

func versionOK(values []string, target string, after bool) bool {
	found := false
	for _, v := range values {
		if v == "" {
			if after {
				return false
			}
			continue
		}
		found = true
		if after {
			if v != target {
				return false
			}
		} else if ok, e := newer(target, v); e != nil || !ok {
			return false
		}
	}
	return found
}

func nativeVersion(after bool) error {
	k, e := registry.OpenKey(registry.LOCAL_MACHINE, uninstall+product, registry.READ|registry.WOW64_64KEY)
	if e != nil {
		return e
	}
	defer k.Close()
	var values []string
	for _, name := range []string{"RevProductVersion", "DisplayVersion", "Version"} {
		v, _, e := k.GetStringValue(name)
		if e != nil && !errors.Is(e, registry.ErrNotExist) {
			return e
		}
		values = append(values, v)
	}
	if !versionOK(values, version, after) {
		return errors.New("unexpected release version")
	}
	return nil
}

func nativeSourceDir() (string, error) {
	self, e := os.Executable()
	if e != nil {
		return "", e
	}
	root := filepath.Dir(self)
	pf, e := known(windows.FOLDERID_ProgramFilesX64)
	if e != nil || !strings.EqualFold(filepath.Dir(root), pf) || !strings.HasPrefix(filepath.Base(root), "RustDeskRev-stage-") || protected(root, true) != nil {
		return "", errors.New("untrusted source")
	}
	entries, e := os.ReadDir(root)
	if e != nil {
		return "", e
	}
	var src string
	for _, f := range entries {
		if f.Name() == "recovery.exe" {
			continue
		}
		if src != "" || !f.IsDir() || !strings.HasPrefix(f.Name(), "rustdeskrev-portable-") {
			return "", errors.New("unexpected staging entry")
		}
		src = filepath.Join(root, f.Name())
	}
	if src == "" || checkLocal(src) != nil {
		return "", errors.New("missing application")
	}
	return src, nil
}

func nativeAction(action, path string) error {
	if !windows.GetCurrentProcessToken().IsElevated() {
		return errors.New("administrator required")
	}
	src, e := nativeSourceDir()
	if e != nil {
		return e
	}
	nativeSource = filepath.Join(src, executable)
	dir, e := stateRoot(true)
	if e != nil {
		return e
	}
	m, e := mgr.Connect()
	if e != nil {
		return e
	}
	defer m.Disconnect()
	if msi, err := location("SOFTWARE\\RustDeskRev\\InstallState\\RustDeskRev"); err != nil || msi != "" {
		return errors.New("MSI conflict")
	}
	active, err := exists(filepath.Join(dir, pending))
	if err != nil {
		return err
	}
	if action == "rollback" || action == "abort" || action == "interrupted" || action == "check" {
		marker := pending
		if !active && action == "rollback" {
			marker = latest
		}
		j, e := readRecord(dir, marker)
		if e != nil || j.Kind != "native" || j.Version != version || len(j.Changes) != 1 || j.Resume == nil || j.Target != j.Changes[0].Live || protected(filepath.Dir(j.Changes[0].Saved), true) != nil {
			return errors.New("invalid recovery state")
		}
		loc, e := location(uninstall + product)
		if e != nil || !strings.EqualFold(loc, j.Target) || checkLocal(loc) != nil || verifyDirectory(filepath.Dir(loc), false, true) != nil {
			return errors.New("registered location changed")
		}
		if action == "rollback" {
			if marker == latest {
				if nativeVersion(true) != nil || verifyStamp(loc, j.Previous) != nil {
					return errors.New("changed installation")
				}
				now, e := serviceInfo(m, product, filepath.Join(loc, executable))
				if e != nil {
					return e
				}
				prev := j.Resume
				if e = snapshotResume(&j, now, true); e != nil || prev.Identity != j.Resume.Identity {
					return errors.New("identity changed")
				}
				if pendingDesktop(dir, j.ID) {
					for _, d := range prev.Desktops {
						j.Resume.Desktops = mergeDesktop(j.Resume.Desktops, d)
					}
				}
				if e = saveRecord(dir, marker, &j); e != nil {
					return e
				}
				if e = moveVacant(filepath.Join(dir, marker), filepath.Join(dir, pending)); e != nil {
					return e
				}
			}
			return nativeRestore(dir, m, &j)
		}
		if (action != "interrupted" && path != j.Target) || j.Owner != filepath.Dir(src) {
			return errors.New("foreign transaction")
		}
		if action == "abort" || action == "interrupted" {
			return nativeRestore(dir, m, &j)
		}
		if e = nativeVersion(true); e != nil {
			return e
		}
		if protected(loc, false) != nil || verifyStamp(src, j.Previous) != nil || verifyStamp(loc, j.Previous) != nil {
			return errors.New("copy mismatch")
		}
		state, e := restoreBackground(dir, m, &j, j.Resume.Wanted, false)
		if e != nil {
			return e
		}
		restoreUI(dir, &j)
		if e = verifyStamp(j.Changes[0].Saved, j.Changes[0].Prior); e != nil {
			return e
		}
		if e = saveRecord(dir, j.ID+".native-complete", &j); e != nil {
			return e
		}
		// Atomic publication. The previous completed record remains under its own id.
		if err := os.Rename(filepath.Join(dir, pending), filepath.Join(dir, latest)); err != nil {
			return err
		}
		// Only the parent self-extractor consumes the completion receipt.
		if e = os.WriteFile(filepath.Join(filepath.Dir(src), "done"), []byte(version), 0600); e != nil {
			return e
		}
		// Cleanup is post-commit. A locked or modified older copy must never
		// turn a successful update into a rollback.
		at := time.Now()
		if state == readyWaiting {
			phase(dir, j.ID, "retention-deferred", at)
		} else if err := prunePrograms(dir, &j); err != nil {
			phase(dir, j.ID, "retention-incomplete", at)
		} else {
			phase(dir, j.ID, "retention-complete", at)
		}
		return nil
	}
	if active {
		return errors.New("finish interrupted update first")
	}
	dest, existing, e := resolveTarget(path)
	if e != nil || !strings.EqualFold(dest, path) || filepath.Base(dest) == "." || inside(src, dest) || inside(dir, dest) || inside(dest, dir) {
		return errors.New("invalid target")
	}
	exe := filepath.Join(dest, executable)
	svc, e := serviceInfo(m, product, exe)
	if strings.HasPrefix(action, "check-") {
		for i := 0; e != nil && i < 20; i++ {
			time.Sleep(250 * time.Millisecond)
			svc, e = serviceInfo(m, product, exe)
		}
	}
	if e != nil {
		return e
	}
	if action == "fresh" && !strings.EqualFold(filepath.Base(dest), product) {
		return errors.New("dedicated directory required")
	}
	if action == "fresh" {
		if existing || svc.Installed {
			return errors.New("already installed")
		}
		return createSafeDirectory(dest, false)
	}
	if !existing || protected(dest, false) != nil {
		return errors.New("unsafe installation")
	}
	j := Journal{ID: newID(), Kind: "native", Version: version, Target: dest, Before: svc, Owner: filepath.Dir(src)}
	disabled := action == "disabled-fresh" || action == "disabled-silent"
	if disabled || action == "check-fresh" || action == "check-silent" {
		if nativeVersion(true) != nil || disabled && svc.Running || !disabled && (!svc.Installed || !svc.Running) {
			return errors.New("first install failed")
		}
		if _, e = restoreBackground(dir, m, &j, svc, false); e != nil {
			return e
		}
		d, e := desktopIdentity(windows.GetCurrentProcessToken())
		if e == nil && d.Session != 0 && strings.HasSuffix(action, "-fresh") {
			// With split UAC, the shell runs in the linked token's logon.
			if linked, e := windows.GetCurrentProcessToken().GetLinkedToken(); e == nil {
				if alt, err := desktopIdentity(linked); err == nil && alt.Session == d.Session {
					d = alt
				}
				linked.Close()
			}
			d.Main = true
			d.Tray = svc.Running
			j.Resume = &RestorePlan{Desktops: []DesktopIntent{d}}
			restoreUI(dir, &j)
		}
		return nil
	}
	if action != "prepare" || nativeVersion(false) != nil {
		return errors.New("not an upgrade")
	}
	if e = snapshotResume(&j, svc, true); e != nil {
		return e
	}
	c, e := programPlan(dest, j.ID, true)
	if e != nil || !c.HadOriginal {
		return errors.New("missing prior install")
	}
	j.Changes = []Change{c}
	for _, n := range []string{"RevProductVersion", "DisplayIcon", "Version", "DisplayVersion", "BuildDate", "VersionMajor", "VersionMinor", "VersionBuild", "EstimatedSize"} {
		j.Registry = append(j.Registry, RegistryValue{Path: uninstall + product, Name: n})
	}
	j.Registry, e = snapshotRegistry(j.Registry)
	if e != nil {
		return e
	}
	j.Previous, e = treeStamp(src)
	if e != nil {
		return e
	}
	if e = createSafeDirectory(c.Staged, false); e != nil {
		return e
	}
	if e = saveRecord(dir, pending, &j); e != nil {
		return e
	}
	phase(dir, j.ID, "native-backup", time.Now())
	if e = stopInstalled(m, product, exe, false); e == nil {
		e = c.apply()
	}
	if e != nil {
		return errors.Join(e, nativeRestore(dir, m, &j))
	}
	return nil
}

func nativeRestore(dir string, m *mgr.Mgr, j *Journal) error {
	if e := j.validateRestore(); e != nil {
		return e
	}
	if e := stopInstalled(m, product, filepath.Join(j.Target, executable), false); e != nil {
		return e
	}
	if e := j.restoreFiles(); e != nil {
		return e
	}
	if e := writeRegistry(j.Registry); e != nil {
		return e
	}
	if e := j.validateRestore(); e != nil {
		return e
	}
	if _, e := restoreBackground(dir, m, j, j.Resume.Wanted, false); e != nil {
		return e
	}
	restoreUI(dir, j)
	phase(dir, j.ID, "native-restored", time.Now())
	return moveVacant(filepath.Join(dir, pending), filepath.Join(dir, fmt.Sprintf("%s.native-restored", j.ID)))
}
