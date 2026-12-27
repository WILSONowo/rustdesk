package main

import (
	"errors"
	"path/filepath"
	"strings"
)

// A failed update must not consume the user's last good rollback. A deliberate
// rollback of a completed update ends here, so repeating it cannot walk further.
func finishRecovery(dir string, j *Journal) error {
	committed, err := exists(filepath.Join(dir, j.ID+".complete"))
	if err != nil {
		return err
	}
	if !committed && j.Previous != "" {
		if len(j.Previous) != 24 || strings.Trim(j.Previous, "0123456789abcdef") != "" || j.Previous == j.ID {
			return errors.New("invalid previous installation ID")
		}
		good, err := readRecord(dir, j.Previous+".complete")
		if err != nil || good.ID != j.Previous || good.Owner != j.Owner || !strings.EqualFold(good.Target, j.Target) {
			return errors.New("上次成功安装的记录不完整，请保留恢复目录")
		}
		if err := saveRecord(dir, "active.json", &good); err != nil {
			return err
		}
	}
	return saveRecord(dir, j.ID+".restored", j)
}
