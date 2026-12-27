//go:build migration

package main

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestVerifyImported(t *testing.T) {
	for _, route := range []string{"", "relay.invalid:21127"} {
		base, source := t.TempDir(), t.TempDir()
		original := sampleProfile(route)
		if err := writeProfile(source, legacy, original); err != nil {
			t.Fatal(err)
		}
		upgraded, err := prepareProfile(original, nil, true)
		if err != nil {
			t.Fatal(err)
		}
		if err = writeProfile(base, product, upgraded); err != nil {
			t.Fatal(err)
		}
		if err = verifyImported(source, base); err != nil {
			t.Fatal(err)
		}
		for _, item := range [][3]string{
			{".toml", "opaque-id", "other-id"},
			{".toml", "1,1,", "2,2,"},
			{".toml", "opaque-password", ""},
			{"2.toml", "primary.invalid", "unintended.invalid"},
			{"2.toml", "opaque-key", "new-key"},
			{"2.toml", "api.invalid", "other-api.invalid"},
			{"2.toml", "relay-server = '" + route + "'", "relay-server = 'unexpected.invalid'"},
		} {
			file := filepath.Join(base, product+item[0])
			data := upgraded[item[0]].data
			changed := bytes.Replace(data, []byte(item[1]), []byte(item[2]), 1)
			if bytes.Equal(data, changed) {
				t.Fatalf("fixture mismatch: %s", item[0])
			}
			if err := os.WriteFile(file, changed, 0600); err != nil {
				t.Fatal(err)
			}
			if err := verifyImported(source, base); err == nil || strings.Contains(err.Error(), "opaque") || strings.Contains(err.Error(), "invalid:") {
				t.Fatal("accepted changed identity or leaked contents", item[0])
			}
			if err := os.WriteFile(file, data, 0600); err != nil {
				t.Fatal(err)
			}
		}
	}
}
