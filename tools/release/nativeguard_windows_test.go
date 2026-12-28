//go:build nativeguard

package main

import (
	"os"
	"path/filepath"
	"testing"
)

func TestNativeUpgrade(t *testing.T) {
	for _, v := range [][]string{{"1.0.3", "1.0.3", "1.0.3"}, {"", "1.0.4", ""}, {"1.0.4", "1.0.4", "1.0.4"}} {
		if !versionOK(v, "1.0.5", false) {
			t.Fatal(v)
		}
	}
	for _, v := range [][]string{{"", "", ""}, {"1.0.4", "1.0.5", ""}, {"1.0.6", "1.0.4", ""}, {"", "1.0.04", ""}} {
		if versionOK(v, "1.0.5", false) {
			t.Fatal(v)
		}
	}
	if !versionOK([]string{"1.0.5", "1.0.5", "1.0.5"}, "1.0.5", true) || versionOK([]string{"1.0.4", "1.0.5", "1.0.5"}, "1.0.5", true) {
		t.Fatal("postcondition")
	}
}
func TestNativeInterruptedSwap(t *testing.T) {
	for _, failure := range []string{"before", "gap", "partial", "extra", "tamper", "complete"} {
		t.Run(failure, func(t *testing.T) {
			dir := t.TempDir()
			live := filepath.Join(dir, product)
			src := filepath.Join(dir, "src")
			must := func(e error) {
				t.Helper()
				if e != nil {
					t.Fatal(e)
				}
			}
			must(os.Mkdir(live, 0700))
			must(os.Mkdir(src, 0700))
			must(os.WriteFile(filepath.Join(live, executable), []byte("1.0.4"), 0600))
			must(os.WriteFile(filepath.Join(src, executable), []byte("1.0.5"), 0600))
			stamp, e := treeStamp(src)
			must(e)
			backup := filepath.Join(dir, "backup")
			must(os.Mkdir(backup, 0700))
			c, e := isolatedPlan(live, backup, "txn", false)
			must(e)
			must(os.Mkdir(c.Staged, 0700))
			if failure == "gap" {
				must(moveVacant(c.Live, c.Saved))
			} else if failure != "before" {
				must(c.apply())
				if failure != "partial" {
					must(os.WriteFile(filepath.Join(live, executable), []byte("1.0.5"), 0600))
				}
				if failure == "extra" {
					must(os.WriteFile(filepath.Join(live, "unexpected.dll"), []byte("x"), 0600))
				}
				if failure == "tamper" {
					must(os.WriteFile(filepath.Join(c.Saved, "changed"), []byte("x"), 0600))
					if c.restore() == nil {
						t.Fatal("accepted modified backup")
					}
					must(verifyStamp(live, stamp))
					return
				}
				if (verifyStamp(live, stamp) == nil) != (failure == "complete") {
					t.Fatal("payload mismatch")
				}
			}
			must(c.restore())
			must(verifyStamp(live, c.Prior))
		})
	}
}
