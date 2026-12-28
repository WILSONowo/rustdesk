//go:build nativeguard && !migration && !msirecovery

package main

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
)

// Only expire a program image with a matching completed journal. Never
// enumerate install folders for deletion, or touch migration/profile backups.
func prunePrograms(dir string, keep *Journal) error {
	vault := filepath.Join(filepath.Dir(keep.Target), "."+product+"-Recovery")
	if err := privateFolder(vault, false); err != nil {
		return err
	}
	return pruneCommitted(dir, vault, keep)
}

func savedProgram(j *Journal, vault string) (Change, bool) {
	if !validID(j.ID) || j.Original != "" || (j.Kind != "native" && j.Kind != "setup") || len(j.Changes) == 0 {
		return Change{}, false
	}
	c := j.Changes[0]
	return c, c.HadOriginal && !c.Remove && c.Installed == "" && c.Live == j.Target &&
		c.Saved == filepath.Join(vault, j.ID+".saved") && c.Staged == filepath.Join(vault, j.ID+".new") &&
		c.Displaced == filepath.Join(vault, j.ID+".reverted")
}

func pruneCommitted(dir, vault string, keep *Journal) error {
	// The install lock is held until this helper exits. Verify both the live
	// pointer and the rollback tree before retiring any other copy.
	active, err := exists(filepath.Join(dir, pending))
	if err != nil || active {
		return errors.New("pending recovery")
	}
	current, err := readRecord(dir, latest)
	c, ok := savedProgram(keep, vault)
	if err != nil || !ok || keep.Kind != "native" || current.ID != keep.ID ||
		current.Target != keep.Target || current.Kind != keep.Kind || len(current.Changes) != 1 ||
		current.Changes[0] != c || verifyStamp(c.Saved, c.Prior) != nil {
		return errors.New("unverified recovery point")
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		return err
	}
	root, err := os.OpenRoot(vault)
	if err != nil {
		return err
	}
	defer root.Close()
	var failures error
	for _, entry := range entries {
		name := entry.Name()
		id, native := strings.CutSuffix(name, ".native-complete")
		if !native {
			id, _ = strings.CutSuffix(name, ".complete")
		}
		if !validID(id) || id == keep.ID || !entry.Type().IsRegular() || checkLocal(filepath.Join(dir, name)) != nil {
			continue
		}
		prior, err := readRecord(dir, name)
		if err != nil || prior.ID != id || prior.Target != keep.Target || native != (prior.Kind == "native") {
			continue
		}
		old, ok := savedProgram(&prior, vault)
		if !ok {
			continue
		}
		info, err := os.Lstat(old.Saved)
		if errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err != nil || !info.IsDir() || verifyStamp(old.Saved, old.Prior) != nil {
			failures = errors.Join(failures, errors.New("changed prior recovery"))
			continue
		}
		if err := root.RemoveAll(id + ".saved"); err != nil {
			failures = errors.Join(failures, err)
		}
	}
	return failures
}
