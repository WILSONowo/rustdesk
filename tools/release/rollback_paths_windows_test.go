package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func linkFixture(t *testing.T) (string, string, string) {
	t.Helper()
	root := t.TempDir()
	live := filepath.Join(root, "Startup", product+" Tray.lnk")
	vault := filepath.Join(root, "recovery")
	for _, d := range []string{filepath.Dir(live), vault} {
		if err := os.Mkdir(d, 0700); err != nil {
			t.Fatal(err)
		}
	}
	exe := filepath.Join(root, executable)
	if err := os.WriteFile(exe, []byte("fixture"), 0600); err != nil {
		t.Fatal(err)
	}
	return live, vault, exe
}

func checkShell(t *testing.T, path string, want int) {
	t.Helper()
	files, err := os.ReadDir(filepath.Dir(path))
	if err != nil || len(files) != want || (want == 1 && files[0].Name() != filepath.Base(path)) {
		t.Fatalf("unexpected shell entries %v %v", files, err)
	}
}

func TestShortcutCycle(t *testing.T) {
	live, vault, exe := linkFixture(t)
	j := Journal{ID: newID(), Target: filepath.Dir(exe)}
	if err := stageLink(&j, vault, live, "--tray", false, ""); err != nil {
		t.Fatal(err)
	}
	checkShell(t, live, 0)
	if !matchesLink(j.Changes[0].Staged, exe, "--tray") {
		t.Fatal("installer link not recognized")
	}
	if err := j.Changes[0].apply(); err != nil {
		t.Fatal(err)
	}
	for range 3 {
		next := Journal{ID: newID(), Target: j.Target}
		if err := addLink(&next, vault, live, "--tray", false); err != nil || len(next.Changes) > 0 {
			t.Fatal("rewrote live shortcut", err)
		}
		checkShell(t, live, 1)
	}
	if err := j.restoreFiles(); err != nil {
		t.Fatal(err)
	}
	if err := j.restoreFiles(); err != nil {
		t.Fatal(err)
	}
	checkShell(t, live, 0)
	if !matchesLink(j.Changes[0].Displaced, exe, "--tray") {
		t.Fatal("rollback lost link")
	}
}

func TestShortcutDisabledAndRestored(t *testing.T) {
	live, vault, exe := linkFixture(t)
	if err := shortcut(live, exe, "--tray"); err != nil {
		t.Fatal(err)
	}
	j := Journal{ID: newID(), Target: filepath.Dir(exe)}
	prior, err := treeStamp(live)
	if err != nil {
		t.Fatal(err)
	}
	if err := stageLink(&j, vault, live, "--tray", true, prior); err != nil {
		t.Fatal(err)
	}
	c := j.Changes[0]
	if err := c.apply(); err != nil {
		t.Fatal(err)
	}
	checkShell(t, live, 0)
	if err := j.restoreFiles(); err != nil {
		t.Fatal(err)
	}
	checkShell(t, live, 1)
	if err := verifyStamp(live, c.Prior); err != nil {
		t.Fatal(err)
	}
}

func oldShortcut(t *testing.T, live, exe, id string) Change {
	t.Helper()
	if err := shortcut(live, exe, "--tray"); err != nil {
		t.Fatal(err)
	}
	c, e := plan(live, id, false)
	if e != nil {
		t.Fatal(e)
	}
	c.Staged += ".lnk"
	if e = shortcut(c.Staged, exe, "--tray"); e != nil {
		t.Fatal(e)
	}
	if e = c.apply(); e != nil {
		t.Fatal(e)
	}
	return c
}

func TestKnownLegacyShortcutOnly(t *testing.T) {
	live, vault, exe := linkFixture(t)
	id := newID()
	c := oldShortcut(t, live, exe, id)
	if !legacyMatch(c, id, exe, "--tray") {
		t.Fatal("missed installer-owned link")
	}
	for _, bad := range []string{strings.Repeat("A", 24), strings.Repeat("a", 16), id + "a", newID()} {
		if legacyMatch(c, bad, exe, "--tray") {
			t.Fatal("unexpected suffix")
		}
	}
	if legacyMatch(c, id, exe, "") || legacyMatch(c, id, exe+"2", "--tray") {
		t.Fatal("wrong target or args")
	}
	bad := c
	bad.Prior = strings.Repeat("0", 64)
	if legacyMatch(bad, id, exe, "--tray") {
		t.Fatal("wrong checksum")
	}
	if err := archiveTo(vault, 1, c); err != nil {
		t.Fatal(err)
	}
	if err := verifyStamp(filepath.Join(vault, "001.saved"), c.Prior); err != nil {
		t.Fatal(err)
	}
	if legacyMatch(c, id, exe, "--tray") {
		t.Fatal("missing link matched")
	}
	checkShell(t, live, 1)
}

func TestHistoryAlreadyMoved(t *testing.T) {
	live, vault, exe := linkFixture(t)
	old := Journal{ID: newID(), Owner: "fixture", Version: "1.0.2", Kind: "setup", Target: filepath.Dir(exe)}
	app := filepath.Join(filepath.Dir(exe), product)
	if err := os.Mkdir(app, 0700); err != nil {
		t.Fatal(err)
	}
	priorApp, err := plan(app, old.ID, false)
	if err != nil {
		t.Fatal(err)
	}
	if err = os.Mkdir(priorApp.Staged, 0700); err != nil {
		t.Fatal(err)
	}
	if err = priorApp.apply(); err != nil {
		t.Fatal(err)
	}
	if err = os.Rename(priorApp.Saved, filepath.Join(vault, "manual-program")); err != nil {
		t.Fatal(err)
	}
	old.Changes = []Change{oldShortcut(t, live, exe, old.ID), priorApp}
	if err := saveRecord(vault, old.ID+".complete", &old); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(old.Changes[0].Saved, filepath.Join(vault, "manual.saved")); err != nil {
		t.Fatal(err)
	}
	next := Journal{ID: newID(), Owner: old.Owner, Version: "test", Kind: "setup", Target: old.Target, Previous: old.ID}
	if _, err := programPlan(app, next.ID, false); err != nil {
		t.Fatal("missing archived program blocked preflight", err)
	}
	if err := addLink(&next, vault, live, "--tray", false); err != nil {
		t.Fatal(err)
	}
	if err := reconcileLinks(vault, &next, map[string]string{live: "--tray"}, filepath.Dir(live), func(string, string, int, Change) error { t.Fatal("tried to archive a missing link"); return nil }); err != nil {
		t.Fatal(err)
	}
	if err := finishRecovery(vault, &next); err != nil {
		t.Fatal(err)
	}
	prior, err := readRecord(vault, "active.json")
	if err != nil || prior.ID != old.ID {
		t.Fatal("lost previous rollback metadata")
	}
	checkShell(t, live, 1)
}

func TestShortcutUnexpectedObjects(t *testing.T) {
	live, vault, exe := linkFixture(t)
	j := Journal{ID: newID(), Target: filepath.Dir(exe)}
	if err := os.Mkdir(live, 0700); err != nil {
		t.Fatal(err)
	}
	if addLink(&j, vault, live, "--tray", false) == nil {
		t.Fatal("accepted directory")
	}
	if privateFolder(exe, true) == nil {
		t.Fatal("accepted file as recovery folder")
	}
	if err := os.Remove(live); err != nil {
		t.Fatal(err)
	}
	if err := os.Link(exe, live); err != nil {
		t.Fatal(err)
	}
	if addLink(&j, vault, live, "--tray", true) == nil {
		t.Fatal("accepted hard link")
	}
	if _, err := isolatedPlan(live, filepath.Dir(live), j.ID, false); err == nil {
		t.Fatal("staging in startup")
	}
}

func TestArchiveConflictAndTampering(t *testing.T) {
	live, vault, exe := linkFixture(t)
	c := oldShortcut(t, live, exe, newID())
	dst := filepath.Join(vault, "002.saved")
	if err := os.WriteFile(dst, []byte("personal"), 0600); err != nil {
		t.Fatal(err)
	}
	if archiveTo(vault, 2, c) == nil {
		t.Fatal("overwrote file")
	}
	if err := verifyStamp(c.Saved, c.Prior); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(c.Saved, []byte("changed"), 0600); err != nil {
		t.Fatal(err)
	}
	if archiveTo(vault, 3, c) == nil {
		t.Fatal("moved modified file")
	}
	b, _ := os.ReadFile(dst)
	if string(b) != "personal" {
		t.Fatal("changed conflict file")
	}
}

func TestProtectedLinkHistory(t *testing.T) {
	live, vault, exe := linkFixture(t)
	old := Journal{ID: newID(), Owner: "fixture", Version: "1.0.2", Kind: "setup", Target: filepath.Dir(exe)}
	c := oldShortcut(t, live, exe, old.ID)
	old.Changes = []Change{c}
	next := Journal{ID: newID(), Owner: old.Owner, Target: old.Target}
	allowed := map[string]string{live: "--tray"}
	calls := 0
	run := func() {
		t.Helper()
		if err := reconcileLinks(vault, &next, allowed, filepath.Dir(live), func(dir, id string, index int, c Change) error {
			calls++
			return archiveTo(dir, index, c)
		}); err != nil {
			t.Fatal(err)
		}
	}
	run()
	if calls != 0 {
		t.Fatal("no journal")
	}
	if err := saveRecord(vault, old.ID+".complete", &old); err != nil {
		t.Fatal(err)
	}
	next.Owner = "other"
	run()
	next.Owner = old.Owner
	delete(allowed, live)
	run()
	if calls != 0 {
		t.Fatal("unowned or unrecognized link")
	}
	allowed[live] = "--tray"
	run()
	run()
	if calls != 1 {
		t.Fatal("expected exactly one archived link")
	}
	checkShell(t, live, 1)
	if err := verifyStamp(filepath.Join(vault, "000.saved"), c.Prior); err != nil {
		t.Fatal(err)
	}
}

func TestLinkReplacementDuringRollback(t *testing.T) {
	live, vault, exe := linkFixture(t)
	j := Journal{ID: newID(), Target: filepath.Dir(exe)}
	if err := stageLink(&j, vault, live, "--tray", false, ""); err != nil {
		t.Fatal(err)
	}
	c := j.Changes[0]
	if err := c.apply(); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(live); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(live, []byte("personal"), 0600); err != nil {
		t.Fatal(err)
	}
	if j.restoreFiles() == nil {
		t.Fatal("displaced modified shortcut")
	}
	if b, _ := os.ReadFile(live); string(b) != "personal" {
		t.Fatal("user file lost")
	}
}

func TestSeparateProgramRollback(t *testing.T) {
	for _, interrupted := range []bool{true, false} {
		root := t.TempDir()
		target := filepath.Join(root, product)
		vault := filepath.Join(root, "recovery")
		for _, d := range []string{target, vault} {
			if err := os.Mkdir(d, 0700); err != nil {
				t.Fatal(err)
			}
		}
		if err := os.WriteFile(filepath.Join(target, executable), []byte("old"), 0600); err != nil {
			t.Fatal(err)
		}
		c, err := isolatedPlan(target, vault, newID(), false)
		if err != nil {
			t.Fatal(err)
		}
		if err = os.Mkdir(c.Staged, 0700); err != nil {
			t.Fatal(err)
		}
		if interrupted {
			err = moveVacant(c.Live, c.Saved)
		} else {
			err = c.apply()
		}
		if err != nil {
			t.Fatal(err)
		}
		for range 2 {
			if err = c.restore(); err != nil {
				t.Fatal(err)
			}
		}
		if err = verifyStamp(target, c.Prior); err != nil {
			t.Fatal(err)
		}
	}
}

func TestRejectInvalidRecoveryRoot(t *testing.T) {
	root := t.TempDir()
	target := filepath.Join(root, product)
	if _, err := programPlan(target, newID(), false); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "."+product+"-Recovery"), []byte("occupied"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := programPlan(target, newID(), true); err == nil {
		t.Fatal("accepted a file in place of a directory")
	}
	if _, err := programPlan(target, "../outside", true); err == nil {
		t.Fatal("invalid installation ID")
	}
}

func TestStagedLinkTamperAndFailure(t *testing.T) {
	live, vault, exe := linkFixture(t)
	j := Journal{ID: newID(), Target: filepath.Dir(exe)}
	if err := stageLink(&j, vault, live, "--tray", false, ""); err != nil {
		t.Fatal(err)
	}
	c := j.Changes[0]
	if err := os.Remove(c.Staged); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(c.Staged, []byte("changed"), 0600); err != nil {
		t.Fatal(err)
	}
	if c.apply() == nil {
		t.Fatal("installed modified link")
	}
	if err := j.restoreFiles(); err != nil {
		t.Fatal(err)
	}
	checkShell(t, live, 0)
	if err := os.WriteFile(live, []byte("personal"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := j.restoreFiles(); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(live); string(b) != "personal" {
		t.Fatal("removed unrelated file")
	}
}

func TestMenuLinkWithoutArguments(t *testing.T) {
	live, _, exe := linkFixture(t)
	if err := shortcut(live, exe, ""); err != nil {
		t.Fatal(err)
	}
	if !matchesLink(live, exe, "") || matchesLink(live, exe, "--tray") {
		t.Fatal("wrong shortcut arguments")
	}
}
