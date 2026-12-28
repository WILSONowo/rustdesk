//go:build migration

package main

import "testing"

func TestMigrationOnlyBeforeRevInstallation(t *testing.T) {
	if migrationTargetAllowed(false) != nil || migrationTargetAllowed(true) == nil {
		t.Fatal("migration must never overwrite Rev")
	}
}
