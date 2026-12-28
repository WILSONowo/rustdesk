package main

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
)

func exists(name string) (bool, error) {
	_, err := os.Lstat(name)
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	return err == nil, err
}

// Every path in this journal comes from an OS known folder or a validated
// installation. Consumers must authenticate the journal directory first.
type Change struct {
	Live, Staged, Saved, Displaced, Prior string
	HadOriginal, Remove                   bool
	// Only used for installer-owned shortcuts. Profiles can legitimately change.
	Installed string `json:"Installed,omitempty"`
}

func plan(live, id string, remove bool) (Change, error) {
	return planChange(Change{Live: live, Staged: live + ".new-" + id, Saved: live + ".old-" + id, Displaced: live + ".reverted-" + id, Remove: remove})
}

func planChange(c Change) (Change, error) {
	live := c.Live
	var err error
	c.HadOriginal, err = exists(live)
	if err != nil {
		return c, err
	}
	if c.HadOriginal {
		c.Prior, err = treeStamp(live)
		if err != nil {
			return c, err
		}
	}
	for _, name := range []string{c.Saved, c.Staged, c.Displaced} {
		if err := checkLocal(name); err != nil {
			return c, err
		}
		if ok, err := exists(name); err != nil || ok {
			return c, errors.New("recovery location unavailable")
		}
	}
	return c, nil
}

// A single-volume rename retains the complete previous tree including its ACL.
// Never delete the previous or displaced version, even during rollback.
func (c Change) apply() error {
	if c.Installed != "" && !c.Remove {
		if err := verifyStamp(c.Staged, c.Installed); err != nil {
			return err
		}
	}
	if c.HadOriginal {
		if err := verifyStamp(c.Live, c.Prior); err != nil {
			return err
		}
		if err := moveVacant(c.Live, c.Saved); err != nil {
			return err
		}
	} else if ok, err := exists(c.Live); ok || err != nil {
		return errors.New("destination changed during preparation")
	}
	if !c.Remove {
		return moveVacant(c.Staged, c.Live)
	}
	return nil
}

func (c Change) restore() error {
	if err := c.canRestore(); err != nil {
		return err
	}
	saved, err := exists(c.Saved)
	if err != nil {
		return err
	}
	if c.HadOriginal && !saved {
		return nil
	}
	if !c.HadOriginal {
		// The stage still exists if the replacement was never made.
		staged, err := exists(c.Staged)
		if err != nil || staged || c.Remove {
			return err
		}
	}
	if live, err := exists(c.Live); err != nil {
		return err
	} else if live {
		if other, err := exists(c.Displaced); err != nil || other {
			return errors.New("recovery conflict, keep both versions")
		}
		if err := moveVacant(c.Live, c.Displaced); err != nil {
			return err
		}
	}
	if saved {
		return moveVacant(c.Saved, c.Live)
	}
	return nil
}

type RegistryValue struct {
	Path, Name string
	Present    bool
	Kind       uint32
	Value      []byte
}
type Service struct {
	Installed, Running bool
	Start              uint32
	Image              string
}
type DesktopIntent struct {
	Session    uint32
	Login      string
	Tray, Main bool
}
type RestorePlan struct {
	Wanted   Service
	Desktops []DesktopIntent
	Identity string
}
type Journal struct {
	Resume                                     *RestorePlan `json:",omitempty"`
	ID, Version, Kind, Owner, Target, Original string
	Before, Legacy                             Service
	Previous, LegacyStamp                      string
	Changes                                    []Change
	Registry                                   []RegistryValue
}

func newID() string {
	var buf [12]byte
	rand.Read(buf[:])
	return hex.EncodeToString(buf[:])
}
func (j *Journal) restoreFiles() error {
	if err := j.validateRestore(); err != nil {
		return err
	}
	var joined error
	for i := len(j.Changes) - 1; i >= 0; i-- {
		if err := j.Changes[i].restore(); err != nil {
			joined = errors.Join(joined, fmt.Errorf("restore item %d: %w", i, err))
		}
	}
	return joined
}
func saveRecord(dir, name string, j *Journal) error {
	f, err := os.OpenFile(filepath.Join(dir, name+".tmp-"+newID()), os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	if err := errors.Join(json.NewEncoder(f).Encode(j), f.Sync(), f.Close()); err != nil {
		return err
	}
	return os.Rename(f.Name(), filepath.Join(dir, name))
}
func readRecord(dir, name string) (Journal, error) {
	var j Journal
	f, err := os.Open(filepath.Join(dir, name))
	if err != nil {
		return j, err
	}
	defer f.Close()
	d := json.NewDecoder(io.LimitReader(f, 1<<20))
	d.DisallowUnknownFields()
	if err = d.Decode(&j); err != nil {
		return j, err
	}
	if len(j.ID) != 24 || strings.Trim(j.ID, "0123456789abcdef") != "" || j.Version == "" {
		return j, errors.New("invalid recovery manifest")
	}
	return j, nil
}
