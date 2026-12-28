package main

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"fmt"
	"os"
	"path/filepath"
	"testing"
)

func fixture(t *testing.T, extra []string) ([]byte, string) {
	return fixtureWithout(t, extra, "")
}

func fixtureWithout(t *testing.T, extra []string, missing string) ([]byte, string) {
	t.Helper()
	b := new(bytes.Buffer)
	w := zip.NewWriter(b)
	for name := range displayFiles {
		if name != missing {
			extra = append(extra, name)
		}
	}
	for _, name := range append([]string{executable, "librustdesk.dll", "flutter_windows.dll", "LICENCE", "data/app.so", "data/icudtl.dat", "data/flutter_assets/AssetManifest.bin"}, extra...) {
		f, err := w.Create("bundle/" + name)
		if err != nil {
			t.Fatal(err)
		}
		if _, err = f.Write([]byte("sample application")); err != nil {
			t.Fatal(err)
		}
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	return b.Bytes(), fmt.Sprintf("%x", sha256.Sum256(b.Bytes()))
}

func TestVerifiedBundle(t *testing.T) {
	b, hash := fixture(t, nil)
	out := t.TempDir()
	if err := extract(b, hash, out); err != nil {
		t.Fatal(err)
	}
	if data, err := os.ReadFile(filepath.Join(out, "data/app.so")); err != nil || string(data) != "sample application" {
		t.Fatal("missing UI")
	}
	for _, extra := range [][]string{{"../escape.dll"}, {"data\\unsafe"}, {"data/../../escape.exe"}, {"data/APP.SO"}, {"data/app.so:stream"}, {"custom.txt"}, {"usbmmidd_v2/deviceinstaller64.exe"}, {"usbmmidd_v2/USBMMIDD.inf"}, {"usbmmidd_v2/x64/extra.dll"}, {"data/app.so."}} {
		b, hash := fixture(t, extra)
		if err := extract(b, hash, ""); err == nil {
			t.Fatal(extra)
		}
	}
	for name := range displayFiles {
		incomplete, digest := fixtureWithout(t, nil, name)
		if err := extract(incomplete, digest, ""); err == nil {
			t.Fatalf("accepted bundle missing %s", name)
		}
	}
	b[0] ^= 1
	if err := extract(b, hash, ""); err == nil {
		t.Fatal("modified data accepted")
	}
}

func TestReleaseOrdering(t *testing.T) {
	for _, row := range []struct {
		a, b  string
		newer bool
	}{{"1.0.0", "1.0.1", false}, {"1.10.0", "1.9.9", true}, {"1.0.0", "1.0.0", false}} {
		n, err := newer(row.a, row.b)
		if err != nil || n != row.newer {
			t.Fatal(row)
		}
	}
	for _, v := range []string{"1.0", "1.a.0", "01.0.0", "1.0.0\n"} {
		if _, err := newer(v, "1.0.0"); err == nil {
			t.Fatal(v)
		}
	}
}

func TestRollbackOnDisk(t *testing.T) {
	for fail := 0; fail <= 9; fail++ {
		dir := t.TempDir()
		j := Journal{ID: newID(), Version: "1.0.0"}
		for i := 0; i < 4; i++ {
			live := filepath.Join(dir, fmt.Sprint(i))
			if i != 1 {
				if err := os.WriteFile(live, []byte("before"), 0600); err != nil {
					t.Fatal(err)
				}
			}
			c, err := plan(live, j.ID, i == 3)
			if err != nil {
				t.Fatal(err)
			}
			if !c.Remove {
				if err := os.WriteFile(c.Staged, []byte("after"), 0600); err != nil {
					t.Fatal(err)
				}
			}
			j.Changes = append(j.Changes, c)
		}
		if err := saveRecord(dir, "active.json", &j); err != nil {
			t.Fatal(err)
		}
		for i, c := range j.Changes {
			if i*2 == fail {
				break
			}
			if i*2+1 == fail {
				if c.HadOriginal {
					if err := os.Rename(c.Live, c.Saved); err != nil {
						t.Fatal(err)
					}
				}
				break
			}
			if err := c.apply(); err != nil {
				t.Fatal(err)
			}
		}
		recovered, err := readRecord(dir, "active.json")
		if err != nil {
			t.Fatal(err)
		}
		for retry := 0; retry < 2; retry++ {
			if err = recovered.restoreFiles(); err != nil {
				t.Fatal(err)
			}
			for i, c := range recovered.Changes {
				b, e := os.ReadFile(c.Live)
				if i == 1 {
					if !os.IsNotExist(e) {
						t.Fatalf("unexpected leftover %d", fail)
					}
				} else if e != nil || string(b) != "before" {
					t.Fatalf("restore %d %d %v", fail, i, e)
				}
			}
		}
	}
}

func TestRecoveryRefusesChangedBackup(t *testing.T) {
	for _, action := range []string{"delete", "edit", "add"} {
		dir := t.TempDir()
		live := filepath.Join(dir, "app")
		if e := os.Mkdir(live, 0700); e != nil {
			t.Fatal(e)
		}
		if e := os.WriteFile(filepath.Join(live, "old"), []byte("old"), 0600); e != nil {
			t.Fatal(e)
		}
		c, e := plan(live, newID(), false)
		if e != nil {
			t.Fatal(e)
		}
		if e = os.Mkdir(c.Staged, 0700); e != nil {
			t.Fatal(e)
		}
		if e = os.WriteFile(filepath.Join(c.Staged, "new"), []byte("new"), 0600); e != nil {
			t.Fatal(e)
		}
		if e = c.apply(); e != nil {
			t.Fatal(e)
		}
		switch action {
		case "delete":
			e = os.Rename(c.Saved, c.Saved+".lost")
		case "edit":
			e = os.WriteFile(filepath.Join(c.Saved, "old"), []byte("bad"), 0600)
		case "add":
			e = os.WriteFile(filepath.Join(c.Saved, "unknown.dll"), []byte("bad"), 0600)
		}
		if e != nil {
			t.Fatal(e)
		}
		if e = c.restore(); e == nil {
			t.Fatalf("accepted %s", action)
		}
		if _, e = os.Stat(filepath.Join(live, "new")); e != nil {
			t.Fatal(e)
		}
	}
}
