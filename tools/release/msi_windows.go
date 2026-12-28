//go:build msirecovery

// Fixed Windows Installer actions. Build with go build -tags msirecovery.
// No product path, command, credentials or public properties are accepted.
package main

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"time"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc/mgr"
)

func init() { installEntry = msiEntry }
func msiEntry() {
	if len(os.Args) != 2 || msiAction(os.Args[1]) != nil {
		os.Exit(1)
	}
}
func msiAction(action string) error {
	owner, err := ownerID()
	if err != nil || owner != "S-1-5-18" {
		return errors.New("installer context required")
	}
	root, err := known(windows.FOLDERID_ProgramFilesX64)
	if err != nil {
		return err
	}
	dest := filepath.Join(root, product)
	exe := filepath.Join(dest, executable)
	dir, err := stateRoot(true)
	if err != nil {
		return err
	}
	m, err := mgr.Connect()
	if err != nil {
		return err
	}
	defer m.Disconnect()
	const key = `SOFTWARE\RustDeskRev\InstallState\RustDeskRev`
	const marker = "msi-active.json"
	loc, err := location(key)
	if err != nil || loc != "" && !strings.EqualFold(loc, dest) {
		return errors.New("msi path mismatch")
	}
	if checkLocal(dest) != nil {
		return errors.New("invalid installation directory")
	}
	if action == "prepare" {
		if other, e := location(uninstall + product); e != nil || other != "" {
			return errors.New("conflicting setup")
		}
		before, e := serviceInfo(m, product, exe)
		if e != nil {
			return e
		}
		if loc == "" && before.Installed {
			return errors.New("unexpected service")
		}
		if loc != "" && protected(dest, false) != nil {
			return errors.New("unsafe prior files")
		}
		j := Journal{ID: newID(), Kind: "msi", Version: version, Before: before, Target: dest}
		want := desired(&j, loc != "")
		if e = snapshotResume(&j, want, loc != ""); e != nil {
			return e
		}
		if loc != "" {
			j.Previous, e = treeStamp(dest)
			if e != nil {
				return e
			}
		}
		if e = saveRecord(dir, marker, &j); e != nil {
			return e
		}
		phase(dir, j.ID, "msi-prepare", time.Now())
		return stopInstalled(m, product, exe, false)
	}
	j, e := readRecord(dir, marker)
	if e != nil || j.Resume == nil || j.Kind != "msi" || j.Version != version || j.Target != dest {
		return errors.New("invalid transaction")
	}
	switch action {
	case "verify":
		if !strings.EqualFold(loc, dest) || protected(dest, false) != nil {
			return errors.New("invalid updated tree")
		}
		_, e = restoreBackground(dir, m, &j, j.Resume.Wanted, false)
		return e
	case "quiesce":
		return stopInstalled(m, product, exe, false)
	case "restore":
		if j.Previous != "" {
			if e = verifyStamp(dest, j.Previous); e != nil {
				return e
			}
			if _, e = restoreBackground(dir, m, &j, j.Resume.Wanted, false); e != nil {
				return e
			}
		}
	case "commit":
	default:
		return errors.New("invalid phase")
	}
	restoreUI(dir, &j)
	phase(dir, j.ID, "msi-"+action, time.Now())
	return os.Rename(filepath.Join(dir, marker), filepath.Join(dir, j.ID+".msi-"+action))
}
