//go:build migration

// Only the launch-release migration tool can read the previous product.
package main

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"sort"
	"strings"
	"time"

	"github.com/pelletier/go-toml/v2"
)

const legacy = "RustDesk"
const fileLimit = 8 << 20
const treeLimit = 128 << 20

type entry struct {
	data []byte
	when time.Time
}
type profile map[string]entry

// Address book and group caches are opaque, device-specific files. Do not
// decrypt or regenerate credentials in the installer.
var allowed = []string{".toml", "2.toml", "_local.toml", "_default.toml", "_ab", "_group"}

func readProfile(dir, name string) (profile, error) {
	return readFiles(dir, name, true)
}

// Live checks only read the identity and server settings. No history scan
// or credential decryption is necessary to check the effective profile.
func readFiles(dir, name string, full bool) (profile, error) {
	items := profile{}
	if err := checkLocal(dir); err != nil {
		return nil, err
	}
	ok, err := exists(dir)
	if err != nil || !ok {
		return items, err
	}
	root, err := os.OpenRoot(dir)
	if err != nil {
		return nil, err
	}
	defer root.Close()
	total := 0
	read := func(rel, dest string) error {
		info, err := root.Lstat(rel)
		if errors.Is(err, os.ErrNotExist) {
			return nil
		}
		if err != nil || !info.Mode().IsRegular() || info.Size() > fileLimit {
			return errors.New("配置文件异常或超过大小上限")
		}
		if err := checkLocal(filepath.Join(dir, rel)); err != nil {
			return errors.New("配置文件不允许使用链接")
		}
		f, err := root.Open(rel)
		if err != nil {
			return errors.New("配置文件无法打开")
		}
		defer f.Close()
		if !singleFile(f) {
			return errors.New("配置文件必须为独立文件")
		}
		data, err := io.ReadAll(io.LimitReader(f, fileLimit+1))
		if err != nil || int64(len(data)) != info.Size() {
			return errors.New("配置文件读取期间发生变化")
		}
		total += len(data)
		if total > treeLimit || len(items) >= 20000 {
			return errors.New("配置超出迁移上限")
		}
		if strings.HasSuffix(rel, ".toml") {
			var check map[string]any
			if err := toml.Unmarshal(data, &check); err != nil {
				return errors.New("配置不是有效 TOML，原文件已保留")
			}
		}
		items[dest] = entry{data, info.ModTime()}
		return nil
	}
	for _, suffix := range allowed {
		if !full && suffix != ".toml" && suffix != "2.toml" {
			continue
		}
		if err := read(name+suffix, suffix); err != nil {
			return nil, err
		}
	}
	if !full {
		return items, nil
	}
	peers, err := root.Lstat("peers")
	if errors.Is(err, os.ErrNotExist) {
		return items, nil
	}
	if err != nil || !peers.IsDir() || checkLocal(filepath.Join(dir, "peers")) != nil {
		return nil, errors.New("设备历史目录无效")
	}
	folder, err := root.Open("peers")
	if err != nil {
		return nil, errors.New("设备历史目录无法打开")
	}
	defer folder.Close()
	names, err := folder.Readdirnames(20001)
	if err != nil && err != io.EOF || len(names) > 20000 {
		return nil, errors.New("设备历史记录过多或不可读")
	}
	for _, file := range names {
		if !strings.HasSuffix(file, ".toml") {
			continue
		}
		rel := filepath.Join("peers", file)
		if err := read(rel, rel); err != nil {
			return nil, err
		}
	}
	return items, nil
}

func writeProfile(dir, name string, items profile) error {
	if err := checkLocal(dir); err != nil {
		return err
	}
	root, err := os.OpenRoot(dir)
	if err != nil {
		return err
	}
	defer root.Close()
	keys := make([]string, 0, len(items))
	for k := range items {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	for _, key := range keys {
		item := items[key]
		file := name + key
		if filepath.Dir(key) == "peers" {
			file = key
			if err := root.MkdirAll("peers", 0700); err != nil {
				return err
			}
		}
		f, err := root.OpenFile(file, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
		if err != nil {
			return errors.New("无法创建配置暂存文件")
		}
		_, write := f.Write(item.data)
		if err := errors.Join(write, f.Sync(), f.Close()); err != nil {
			return errors.New("无法持久化配置")
		}
		if !item.when.IsZero() {
			if err := root.Chtimes(file, item.when, item.when); err != nil {
				return errors.New("无法保留历史顺序")
			}
		}
	}
	actual, err := readProfile(dir, name)
	if err != nil || len(actual) != len(items) {
		return errors.New("配置完整性检查失败")
	}
	for k, v := range items {
		if a, ok := actual[k]; !ok || !bytes.Equal(v.data, a.data) {
			return errors.New("暂存配置校验不通过")
		}
	}
	return nil
}

func decode(e entry) (map[string]any, error) {
	obj := map[string]any{}
	if err := toml.Unmarshal(e.data, &obj); err != nil {
		return nil, errors.New("无法读取 TOML 设置")
	}
	return obj, nil
}
func encode(obj map[string]any) (entry, error) {
	data, err := toml.Marshal(obj)
	if err != nil {
		return entry{}, errors.New("无法保存配置")
	}
	value := entry{data: data}
	actual, err := decode(value)
	if err != nil || !reflect.DeepEqual(actual, obj) {
		return entry{}, errors.New("配置转换会丢失数据，已停止")
	}
	return value, nil
}
func options(obj map[string]any) (map[string]any, error) {
	if _, ok := obj["options"]; !ok {
		obj["options"] = map[string]any{}
	}
	opts, ok := obj["options"].(map[string]any)
	if !ok {
		return nil, errors.New("异常的 options 数据")
	}
	for _, v := range opts {
		if _, ok := v.(string); !ok {
			return nil, errors.New("配置中存在非文本选项")
		}
	}
	return opts, nil
}
func hasIdentity(p profile) bool {
	id, err := decode(p[".toml"])
	if err != nil {
		return false
	}
	a, _ := id["enc_id"].(string)
	b, _ := id["id"].(string)
	pair, _ := id["key_pair"].([]any)
	if len(pair) != 2 || (a == "" && b == "") {
		return false
	}
	for i, k := range pair {
		data, ok := k.([]any)
		if !ok || len(data) != 64-i*32 {
			return false
		}
		for _, v := range data {
			n, ok := v.(int64)
			if !ok || n < 0 || n > 255 {
				return false
			}
		}
	}
	return true
}

func prepareProfile(original, current profile, requireIdentity bool) (profile, error) {
	if requireIdentity && !hasIdentity(original) {
		return nil, errors.New("原版设备身份不完整，已停止以避免重新生成 ID")
	}
	result := profile{}
	for key, val := range original {
		result[key] = val
	}
	oldSettings, err := decode(original["2.toml"])
	if err != nil {
		return nil, err
	}
	service, err := options(oldSettings)
	if err != nil {
		return nil, err
	}
	host, _ := service["custom-rendezvous-server"].(string)
	key, _ := service["key"].(string)
	if requireIdentity && (strings.TrimSpace(host) == "" || strings.TrimSpace(key) == "") {
		return nil, errors.New("原版缺少自建 ID 服务器或 Key，请先核对正式线路")
	}
	if strings.Contains(strings.ToLower(host), "rd-mp4.neko-arc.dynv6.net") {
		return nil, errors.New("原版仍指向测试线路，未自动改写正式配置")
	}
	local, err := decode(original["_local.toml"])
	if err != nil {
		return nil, err
	}
	prefs, err := options(local)
	if err != nil {
		return nil, err
	}
	for _, k := range []string{"enable-tcp-punch", "enable-udp-punch", "enable-ipv6-punch"} {
		prefs[k] = "Y"
		service["mp-"+k] = "Y"
	}
	prefs["enable-webrtc"] = "N"
	service["mp-enable-webrtc"] = "N"
	service["allow-adaptive-video"] = "Y"
	service["enable-quic-relay"] = "Y"
	service["enable-backup-connection"] = "Y"
	// A prior explicit opt-out survives replacement. Never copy an acknowledgment
	// to the new profile. The UI must display its own notice first.
	delete(service, "rev-diagnostics-notice")
	rev, err := decode(current["2.toml"])
	if err != nil {
		return nil, err
	}
	revOptions, err := options(rev)
	if err != nil {
		return nil, err
	}
	if revOptions["enable-rev-diagnostics"] == "N" {
		service["enable-rev-diagnostics"] = "N"
	}
	for k, obj := range map[string]map[string]any{"2.toml": oldSettings, "_local.toml": local} {
		e, err := encode(obj)
		if err != nil {
			return nil, err
		}
		result[k] = e
	}
	// A test-only peer may have the same numeric ID on a different server.
	// Only carry display history, never its passwords or trust credentials.
	for key, v := range current {
		if filepath.Dir(key) != "peers" {
			continue
		}
		if _, present := result[key]; present {
			continue
		}
		peer, err := decode(v)
		if err != nil {
			return nil, err
		}
		info, ok := peer["info"].(map[string]any)
		if !ok {
			continue
		}
		summary := map[string]any{}
		for _, k := range []string{"username", "hostname", "platform"} {
			if s, ok := info[k].(string); ok {
				summary[k] = s
			}
		}
		e, err := encode(map[string]any{"info": summary})
		if err != nil {
			return nil, fmt.Errorf("历史记录合并失败: %w", err)
		}
		e.when = v.when
		result[key] = e
	}
	return result, nil
}
