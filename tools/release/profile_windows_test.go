//go:build migration

package main

import (
	"os"
	"path/filepath"
	"testing"
)

func TestServiceProfileSelection(t *testing.T) {
	for _, variant := range []string{`ServiceProfiles\LocalService`, `System32\config\systemprofile`} {
		root := t.TempDir()
		if _, e := machineLocation(root); e == nil {
			t.Fatal("accepted missing service identity")
		}
		preferred := locationFor(filepath.Join(root, variant, `AppData\Roaming`), "service", true)
		create := func(path string, productName string) {
			t.Helper()
			if err := os.MkdirAll(path, 0700); err != nil {
				t.Fatal(err)
			}
			if err := writeProfile(path, productName, sampleProfile("")); err != nil {
				t.Fatal(err)
			}
		}
		create(preferred.src, legacy)
		create(preferred.dst, product)
		if actual, err := machineLocation(root); err != nil || actual != preferred {
			t.Fatal(actual, err)
		}
		other := `ServiceProfiles\LocalService`
		if variant == other {
			other = `System32\config\systemprofile`
		}
		alternate := locationFor(filepath.Join(root, other, `AppData\Roaming`), "service", true)
		create(alternate.dst, product)
		if _, err := machineLocation(root); err == nil {
			t.Fatal("accepted mismatched service profile")
		}
		create(alternate.src, legacy)
		if _, err := machineLocation(root); err == nil {
			t.Fatal("accepted ambiguous service profile")
		}
	}
}

func TestPreviewProfilesNeverWriteAndRejectMalformedHistory(t *testing.T) {
	for _, relay := range []string{"", "relay.invalid:21127"} {
		base := t.TempDir()
		p := locationFor(base, "service", true)
		if err := os.MkdirAll(p.src, 0700); err != nil {
			t.Fatal(err)
		}
		if err := writeProfile(p.src, legacy, sampleProfile(relay)); err != nil {
			t.Fatal(err)
		}
		stamp, err := treeStamp(base)
		if err != nil {
			t.Fatal(err)
		}
		if err := previewProfile(p); err != nil {
			t.Fatal(err)
		}
		if err := verifyStamp(base, stamp); err != nil {
			t.Fatal("created destination or changed original during preview")
		}
		if err := os.MkdirAll(p.dst, 0700); err != nil {
			t.Fatal(err)
		}
		if err := writeProfile(p.dst, product, sampleProfile("")); err != nil {
			t.Fatal(err)
		}
		if err := previewProfile(p); err != nil {
			t.Fatal(err)
		}
		for _, dir := range []string{p.dst, p.src} {
			file := filepath.Join(dir, "peers", "p1.toml")
			old, err := os.ReadFile(file)
			if err != nil {
				t.Fatal(err)
			}
			if err = os.WriteFile(file, []byte("broken=["), 0600); err != nil {
				t.Fatal(err)
			}
			before, err := treeStamp(base)
			if err != nil {
				t.Fatal(err)
			}
			if err = previewProfile(p); err == nil || verifyStamp(base, before) != nil {
				t.Fatal("malformed data must stop preview without writes")
			}
			if err = os.WriteFile(file, old, 0600); err != nil {
				t.Fatal(err)
			}
		}
	}
}
