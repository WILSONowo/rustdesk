package main

import (
	"encoding/binary"
	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
	"os"
	"path/filepath"
	"testing"
)

func TestInstallerVersionAndDate(t *testing.T) {
	oldVersion, oldDate := version, buildDate
	defer func() { version, buildDate = oldVersion, oldDate }()
	version, buildDate = "1.0.0", "2026-12-27T08:45:00Z"
	values, err := registryChanges(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]uint32{"VersionMajor": 1, "VersionMinor": 0, "VersionBuild": 0}
	foundDate := false
	for _, v := range values {
		if n, ok := want[v.Name]; ok && v.Kind == registry.DWORD && binary.LittleEndian.Uint32(v.Value) == n {
			delete(want, v.Name)
		}
		if v.Name == "BuildDate" && v.Kind == registry.SZ {
			var units []uint16
			for i := 0; i+1 < len(v.Value); i += 2 {
				units = append(units, binary.LittleEndian.Uint16(v.Value[i:]))
			}
			foundDate = windows.UTF16ToString(units) == buildDate
		}
	}
	if !foundDate || len(want) != 0 {
		t.Fatal("installer must replace stale version fields and preserve the native UTC build date")
	}
}

func TestCreateIsolatedLink(t *testing.T) {
	path := filepath.Join(t.TempDir(), "sample.lnk")
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	if err := shortcut(path, exe, "--tray"); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	if err != nil || len(data) < 80 || data[0] != 76 {
		t.Fatal("invalid shell link")
	}
}

func TestInstallDirectoryGuard(t *testing.T) {
	root, err := known(windows.FOLDERID_ProgramFilesX64)
	if err != nil {
		t.Fatal(err)
	}
	if err = protected(root, false); err != nil {
		t.Fatal(err)
	}
	for _, p := range []string{`C:\`, `C:\Program Files\..\System32`, `\\share\folder\app`, `C:\Program Files\app.`, `C:\folder\app:user`} {
		if checkLocal(p) == nil {
			t.Fatal("accepted path", p)
		}
	}
}

func TestFailedUpdateKeepsPreviousRecovery(t *testing.T) {
	dir := t.TempDir()
	orig := Journal{ID: newID(), Owner: "sample", Version: "1.0.0", Kind: "migration", Target: dir}
	if e := saveRecord(dir, orig.ID+".complete", &orig); e != nil {
		t.Fatal(e)
	}
	recent := Journal{ID: newID(), Owner: orig.Owner, Version: "1.0.1", Previous: orig.ID, Kind: "setup", Target: dir}
	if e := saveRecord(dir, "active.json", &recent); e != nil {
		t.Fatal(e)
	}
	if e := finishRecovery(dir, &recent); e != nil {
		t.Fatal(e)
	}
	restored, e := readRecord(dir, "active.json")
	if e != nil || restored.ID != orig.ID {
		t.Fatalf("lost prior recovery %v", e)
	}
	if e = saveRecord(dir, "active.json", &recent); e != nil {
		t.Fatal(e)
	}
	if e = saveRecord(dir, recent.ID+".complete", &recent); e != nil {
		t.Fatal(e)
	}
	if e = finishRecovery(dir, &recent); e != nil {
		t.Fatal(e)
	}
	restored, e = readRecord(dir, "active.json")
	if e != nil || restored.ID != recent.ID {
		t.Fatal("repeated rollback must stop")
	}
}
