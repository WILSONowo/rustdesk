//go:build migration

package main

import (
	"errors"
	"reflect"
)

// Verify against the private pre-switch copy. Registration alone is
// insufficient: a freshly generated device can also become ready.
func verifyImported(backup, live string) error {
	before, err := readFiles(backup, legacy, false)
	if err != nil {
		return err
	}
	after, err := readFiles(live, product, false)
	if err != nil {
		return err
	}
	if !hasIdentity(before) || !hasIdentity(after) {
		return errors.New("迁移后设备身份不完整")
	}
	a, _ := decode(before[".toml"])
	b, _ := decode(after[".toml"])
	// Do not log or decrypt the device ID, key pair or password. An unexpected
	// ID storage change requires manual verification, even when IPC is healthy.
	id := "enc_id"
	if value, _ := a[id].(string); value == "" {
		id = "id"
	}
	if a[id] != b[id] || !reflect.DeepEqual(a["key_pair"], b["key_pair"]) {
		return errors.New("迁移后设备身份不一致")
	}
	oldPassword, _ := a["password"].(string)
	newPassword, _ := b["password"].(string)
	if oldPassword != "" && newPassword == "" {
		return errors.New("迁移后固定密码状态不一致")
	}
	settings := func(data profile) (map[string]any, error) {
		doc, e := decode(data["2.toml"])
		if e != nil {
			return nil, e
		}
		return options(doc)
	}
	old, err := settings(before)
	if err != nil {
		return err
	}
	current, err := settings(after)
	if err != nil {
		return err
	}
	for _, key := range []string{"custom-rendezvous-server", "key", "relay-server", "api-server"} {
		start, _ := old[key].(string)
		now, _ := current[key].(string)
		if start != now || start == "" && (key == "custom-rendezvous-server" || key == "key") {
			return errors.New("迁移后 ID 服务器、Key、中继或 API 配置不一致")
		}
	}
	return nil
}
