//go:build !migration

package main

import (
	"golang.org/x/sys/windows/svc/mgr"
	"path/filepath"
)

const operation = "setup"
const heading = "RustDeskRev 安装与更新"

func selectTarget(request string) (string, string, bool, error) {
	dest, existing, err := resolveTarget(request)
	return dest, "", existing, err
}
func inspectLegacy(_ *mgr.Mgr, _ *Journal) error { return nil }
func stopLegacy(_ *mgr.Mgr, _ *Journal) error    { return nil }
func prepareLegacy(_ *Journal) error             { return nil }
func verifyLegacy(_ string, _ *Journal) error    { return nil }
func restoreLegacy(_ *mgr.Mgr, _ *Journal) error { return nil }
func desired(j *Journal, existing bool) Service {
	if existing {
		return j.Before
	}
	return Service{true, true, mgr.StartAutomatic, filepath.Join(j.Target, executable)}
}
