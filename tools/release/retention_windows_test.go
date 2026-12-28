//go:build nativeguard && !migration && !msirecovery

package main

import (
	"os"
	"path/filepath"
	"testing"
)

func TestRetainOneCommittedProgram(t *testing.T) {
	for _, tc := range []string{"normal", "pending", "damaged-current", "damaged-older", "foreign", "migration", "forged-path", "stale-pointer"} {
		t.Run(tc, func(t *testing.T) {
			dir := t.TempDir()
			target := filepath.Join(dir, product)
			vault := filepath.Join(dir, "."+product+"-Recovery")
			must := func(err error) {
				t.Helper()
				if err != nil {
					t.Fatal(err)
				}
			}
			must(os.Mkdir(vault, 0700))
			must(os.Mkdir(target, 0700))
			must(os.WriteFile(filepath.Join(target, executable), []byte("original"), 0600))
			upgrade := func(kind, version string) Journal {
				id := newID()
				ch, e := isolatedPlan(target, vault, id, false)
				must(e)
				must(os.Mkdir(ch.Staged, 0700))
				must(os.WriteFile(filepath.Join(ch.Staged, executable), []byte(version), 0600))
				must(ch.apply())
				j := Journal{ID: id, Target: target, Version: version, Kind: kind, Changes: []Change{ch}}
				suffix := ".native-complete"
				if kind != "native" {
					suffix = ".complete"
				}
				must(saveRecord(dir, id+suffix, &j))
				return j
			}
			first := upgrade("setup", "1.0.3")
			second := upgrade("native", "1.0.4")
			newest := upgrade("native", "1.0.5")
			keep := newest.Changes[0]
			prior := second.Changes[0]
			must(saveRecord(dir, latest, &newest))
			untouched := filepath.Join(vault, newID()+".saved")
			must(os.Mkdir(untouched, 0700))
			switch tc {
			case "pending":
				must(saveRecord(dir, pending, &second))
			case "damaged-current":
				must(os.WriteFile(filepath.Join(keep.Saved, "added"), nil, 0600))
			case "damaged-older":
				must(os.WriteFile(filepath.Join(prior.Saved, "added"), nil, 0600))
			case "foreign":
				second.Target = target + "2"
				must(saveRecord(dir, second.ID+".native-complete", &second))
			case "migration":
				first.Kind = "migration"
				must(saveRecord(dir, first.ID+".complete", &first))
			case "forged-path":
				second.Changes[0].Saved = untouched
				must(saveRecord(dir, second.ID+".native-complete", &second))
			case "stale-pointer":
				must(saveRecord(dir, latest, &second))
			}
			err := pruneCommitted(dir, vault, &newest)
			blocked := tc == "pending" || tc == "damaged-current" || tc == "stale-pointer"
			if (err != nil) != (blocked || tc == "damaged-older") {
				t.Fatal(err)
			}
			verify := func(path string, want bool) {
				t.Helper()
				actual, e := exists(path)
				must(e)
				if actual != want {
					t.Fatalf("%s exists=%t", filepath.Base(path), actual)
				}
			}
			verify(keep.Saved, true)
			verify(untouched, true)
			verify(first.Changes[0].Saved, blocked || tc == "migration")
			verify(prior.Saved, blocked || tc == "damaged-older" || tc == "foreign" || tc == "forged-path")
			if tc == "normal" {
				must(pruneCommitted(dir, vault, &newest))
				must(newest.restoreFiles())
				must(verifyStamp(target, keep.Prior))
			}
		})
	}
}
