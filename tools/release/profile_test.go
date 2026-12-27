//go:build migration

package main

import (
	"bytes"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

func sampleProfile(relay string) profile {
	now := time.Now().Add(-48 * time.Hour)
	e := func(s string) entry { return entry{[]byte(s), now} }
	return profile{
		".toml":       e("enc_id='opaque-id'\npassword='opaque-password'\nsalt='opaque-salt'\nkey_pair=[[" + strings.Repeat("1,", 64) + "],[" + strings.Repeat("2,", 32) + "]]\n"),
		"2.toml":      e("nat_type=2\n[socks]\nproxy='127.0.0.1:9'\npassword='opaque-socks'\n[options]\ncustom-rendezvous-server='primary.invalid:21116'\nkey='opaque-key'\napi-server='https://api.invalid'\nrelay-server='" + relay + "'\ndisable-udp='Y'\nstop-service='Y'\nforce-always-relay='Y'\n"),
		"_local.toml": e("fav=['p1']\n[options]\nlang='zh-cn'\naccess_token='opaque-token'\n"),
		"_ab":         e("address book opaque bytes"), "_group": e("opaque group"),
		filepath.Join("peers", "p1.toml"): e("password=[1,2]\n[info]\nhostname='original'\n"),
	}
}

func TestProfileAndRollback(t *testing.T) {
	for _, relay := range []string{"", "relay.invalid:21127"} {
		dir := t.TempDir()
		old := filepath.Join(dir, "old")
		live := filepath.Join(dir, "rev")
		for _, p := range []string{old, live} {
			if err := os.Mkdir(p, 0700); err != nil {
				t.Fatal(err)
			}
		}
		first := sampleProfile(relay)
		second := sampleProfile("lab.invalid")
		second["2.toml"] = entry{data: []byte("[options]\ncustom-rendezvous-server='lab.invalid'\nkey='test-key'\nenable-rev-diagnostics='N'\n")}
		p1, p2 := filepath.Join("peers", "p1.toml"), filepath.Join("peers", "p2.toml")
		second[p1] = entry{data: []byte("password=[3,4]")}
		second[p2] = entry{data: []byte("trusted_device_v2='never-copy'\npassword=[1,3]\n[info]\nhostname='old rev'\n")}
		if err := writeProfile(old, legacy, first); err != nil {
			t.Fatal(err)
		}
		if err := writeProfile(live, product, second); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(old, "private.log"), []byte("ignore"), 0600); err != nil {
			t.Fatal(err)
		}
		source, err := readProfile(old, legacy)
		if err != nil {
			t.Fatal(err)
		}
		dst, err := readProfile(live, product)
		if err != nil {
			t.Fatal(err)
		}
		migrated, err := prepareProfile(source, dst, true)
		if err != nil {
			t.Fatal(err)
		}
		c, err := plan(live, newID(), false)
		if err != nil {
			t.Fatal(err)
		}
		if err = os.Mkdir(c.Staged, 0700); err != nil {
			t.Fatal(err)
		}
		if err = writeProfile(c.Staged, product, migrated); err != nil {
			t.Fatal(err)
		}
		if err = c.apply(); err != nil {
			t.Fatal(err)
		}
		p, err := readProfile(live, product)
		if err != nil {
			t.Fatal(err)
		}
		for _, key := range []string{".toml", "_ab", "_group", p1} {
			if !bytes.Equal(first[key].data, p[key].data) {
				t.Fatal("original identity, history or caches changed")
			}
		}
		if len(p) != len(first)+1 || bytes.Contains(p[p2].data, []byte("never-copy")) || bytes.Contains(p[p2].data, []byte("password")) || !bytes.Contains(p[p2].data, []byte("old rev")) {
			t.Fatal("unsafe merge")
		}
		for _, name := range []string{"2.toml", "_local.toml"} {
			cfg, _ := decode(p[name])
			opts, _ := options(cfg)
			before, _ := decode(first[name])
			expected, _ := options(before)
			for k, v := range expected {
				if opts[k] != v {
					t.Fatal("profile changed", k)
				}
			}
			delete(cfg, "options")
			delete(before, "options")
			if !reflect.DeepEqual(cfg, before) {
				t.Fatal("other preferences changed")
			}
			if name == "2.toml" {
				if opts["enable-rev-diagnostics"] != "N" {
					t.Fatal("lost opt out")
				}
				for _, k := range []string{"enable-quic-relay", "enable-backup-connection", "allow-adaptive-video", "mp-enable-ipv6-punch", "mp-enable-udp-punch", "mp-enable-tcp-punch"} {
					if opts[k] != "Y" {
						t.Fatal(k)
					}
				}
			} else if opts["enable-webrtc"] != "N" || opts["enable-tcp-punch"] != "Y" || opts["enable-udp-punch"] != "Y" || opts["enable-ipv6-punch"] != "Y" {
				t.Fatal("wrong local defaults")
			}
		}
		if err = c.restore(); err != nil {
			t.Fatal(err)
		}
		restored, err := readProfile(live, product)
		if err != nil || !bytes.Equal(restored["2.toml"].data, second["2.toml"].data) {
			t.Fatal("lost trial profile")
		}
	}
}
func TestProfileFailClosed(t *testing.T) {
	p := sampleProfile("")
	delete(p, ".toml")
	if _, err := prepareProfile(p, nil, true); err == nil {
		t.Fatal("identity lost")
	}
	p = sampleProfile("")
	p["2.toml"] = entry{data: []byte("[options]\ncustom-rendezvous-server='rd-mp4.neko-arc.dynv6.net:22116'\nkey='key'\n")}
	if _, err := prepareProfile(p, nil, true); err == nil {
		t.Fatal("accepted test route")
	}
	dir := t.TempDir()
	path := filepath.Join(dir, legacy+".toml")
	if err := os.WriteFile(path, []byte("password='never-reveal' invalid"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := readProfile(dir, legacy); err == nil || strings.Contains(err.Error(), "never-reveal") {
		t.Fatal("invalid TOML or leaked diagnostic")
	}
	if err := os.Link(path, filepath.Join(dir, "hardlink")); err != nil {
		t.Fatal(err)
	}
	if single, err := os.Open(path); err != nil {
		t.Fatal(err)
	} else {
		defer single.Close()
		if singleFile(single) {
			t.Fatal("hardlink accepted")
		}
	}
}
