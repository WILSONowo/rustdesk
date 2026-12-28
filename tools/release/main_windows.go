//go:build !nativeguard

package main

import (
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc/mgr"
)

var updateOnly = flag.Bool("update", false, "upgrade an existing Rev Setup installation")
var apply = flag.Bool("apply", false, "apply after reading the preview")
var dryRun = flag.Bool("dry-run", false, "check installed state without writing")
var rollback = flag.Bool("rollback", false, "restore the previous installation")
var verify = flag.Bool("verify", false, "verify only the embedded archive")
var directory = flag.String("install-dir", "", "new installation directory")
var offline = flag.Bool("allow-offline", false, "require local IPC but not external ID registration")
var sid = flag.String("initiator", "", "internal elevation check")

func message(body string, style uint32) int32 {
	title, e1 := windows.UTF16PtrFromString(heading + " " + version)
	text, e2 := windows.UTF16PtrFromString(body)
	if e1 != nil || e2 != nil {
		return 0
	}
	code, _ := windows.MessageBox(0, text, title, style|windows.MB_SETFOREGROUND)
	return code
}
func interactive() bool { return !*apply && !*dryRun && !*verify }

var health string

var installEntry = setupEntry

func main() { installEntry() }
func setupEntry() {
	flag.Parse()
	if err := run(); err != nil {
		if interactive() {
			message(err.Error(), windows.MB_ICONERROR)
		} else {
			fmt.Fprintln(os.Stderr, err)
		}
		os.Exit(1)
	}
}
func elevate(id string) error {
	image, err := os.Executable()
	if err != nil {
		return err
	}
	exe, err := windows.UTF16PtrFromString(image)
	if err != nil {
		return err
	}
	verb, _ := windows.UTF16PtrFromString("runas")
	args := append([]string{"--initiator", id}, os.Args[1:]...)
	params, err := windows.UTF16PtrFromString(windows.ComposeCommandLine(args))
	if err != nil {
		return err
	}
	return windows.ShellExecute(0, verb, exe, params, nil, windows.SW_SHOWNORMAL)
}

func run() error {
	if *updateOnly {
		if operation != "setup" || *apply || *dryRun || *verify || *rollback || *directory != "" || *offline || *sid != "" {
			return errors.New("更新模式仅支持已安装的 RustDeskRev Setup")
		}
		*apply = true
	}
	if flag.NArg() != 0 || *dryRun && *apply || *rollback && (*directory != "" || *dryRun) || *verify && (*apply || *rollback) {
		return errors.New("参数冲突")
	}
	if *verify {
		if err := bundle(""); err != nil {
			return err
		}
		fmt.Println(product, version, operation, "verified")
		return nil
	}
	id, err := ownerID()
	if err != nil {
		return err
	}
	if *sid != "" && *sid != id {
		return errors.New("请使用原登录账户提升权限，避免迁移到错误的用户配置")
	}
	if !windows.GetCurrentProcessToken().IsElevated() && !*dryRun {
		if *apply || *sid != "" {
			return errors.New("请从管理员终端执行")
		}
		return elevate(id)
	}
	if *dryRun && !windows.GetCurrentProcessToken().IsElevated() {
		if err := bundle(""); err != nil {
			return err
		}
		target, _, update, err := selectTarget(*directory)
		if err == nil {
			fmt.Printf("%s %s, path=%s, existing=%t, no changes\n", operation, version, target, update)
			fmt.Println("LIMITED: payload and path only. Use --dry-run as administrator for service and migration checks.")
		}
		return err
	}
	dir, err := stateRoot(!*dryRun)
	if err != nil {
		return err
	}
	if !*dryRun {
		// An exclusive file handle is released even on power failure.
		p, err := windows.UTF16PtrFromString(filepath.Join(dir, "installer.lock"))
		if err != nil {
			return err
		}
		h, err := windows.CreateFile(p, windows.GENERIC_WRITE, 0, nil, windows.OPEN_ALWAYS, windows.FILE_ATTRIBUTE_NORMAL, 0)
		if err != nil {
			return errors.New("另一个安装或恢复进程正在运行")
		}
		defer windows.CloseHandle(h)
	}
	m, err := mgr.Connect()
	if err != nil {
		return err
	}
	defer m.Disconnect()
	last, err := readRecord(dir, "active.json")
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	var previous string
	if last.ID != "" {
		// A service-initiated update must preserve the original rollback owner.
		if *updateOnly && id == "S-1-5-18" && last.Owner != "" {
			id = last.Owner
		}
		if last.Owner != id {
			return errors.New("请使用上次执行升级的账户")
		}
		committed, err := exists(filepath.Join(dir, last.ID+".complete"))
		if err != nil {
			return err
		}
		reverted, err := exists(filepath.Join(dir, last.ID+".restored"))
		if err != nil {
			return err
		}
		if !reverted && committed {
			previous = last.ID
		}
		if !reverted && (*rollback || !committed) {
			if last.Kind != operation || last.Version != version {
				return fmt.Errorf("请使用 %s %s 的原安装包执行 --rollback", last.Kind, last.Version)
			}
			if !*rollback && !interactive() {
				return errors.New("检测到中断的安装，请先执行 --rollback")
			}
			if interactive() && message("将关闭客户端并还原本次变更前的程序、服务及已迁移的配置。\n\n"+last.Target+"\n\n确认回滚？", windows.MB_YESNO|windows.MB_DEFBUTTON2) != 6 {
				return nil
			}
			lock, err := lockParent(last.Target)
			if err != nil {
				return err
			}
			defer windows.CloseHandle(lock)
			if committed && last.Original == "" {
				current, e := serviceInfo(m, product, filepath.Join(last.Target, executable))
				if e != nil {
					return e
				}
				prior := last.Resume
				if e = snapshotResume(&last, current, true); e != nil {
					return e
				}
				if prior != nil && pendingDesktop(dir, last.ID) {
					for _, d := range prior.Desktops {
						last.Resume.Desktops = mergeDesktop(last.Resume.Desktops, d)
					}
				}
				if !last.Before.Installed {
					last.Resume.Desktops = nil
				}
			}
			if err := recoverInstall(dir, m, &last); err != nil {
				return err
			}
			return success("已恢复先前的安装和服务状态。")
		}
	}
	if *rollback {
		return errors.New("没有可回滚的安装")
	}
	if err := bundle(""); err != nil {
		return err
	}
	j := Journal{ID: newID(), Previous: previous, Owner: id, Version: version, Kind: operation}
	var existing bool
	j.Target, j.Original, existing, err = selectTarget(*directory)
	if err != nil {
		return err
	}
	if *updateOnly && (!existing || last.ID == "" || !strings.EqualFold(last.Target, j.Target)) {
		return errors.New("安装记录与更新目标不一致，请手动运行安装包")
	}
	if inside(j.Target, dir) || inside(dir, j.Target) {
		return errors.New("安装路径与恢复目录重叠")
	}
	if operation == "migration" {
		if ok, err := exists(filepath.Join(dir, "migrated.json")); err != nil || ok {
			return errors.New("已经迁移过，请使用常规 Setup 更新")
		}
	}
	lock, err := lockParent(j.Target)
	if err != nil {
		return err
	}
	defer windows.CloseHandle(lock)
	if err = verifyDirectory(filepath.Dir(j.Target), false, true); err != nil {
		return err
	}
	j.Before, err = serviceInfo(m, product, filepath.Join(j.Target, executable))
	if err != nil {
		return err
	}
	if !existing && j.Before.Installed {
		return errors.New("服务与安装记录不符")
	}
	if err = inspectLegacy(m, &j); err != nil {
		return err
	}
	want := desired(&j, existing)
	if err = snapshotResume(&j, want, existing); err != nil {
		return err
	}
	want = j.Resume.Wanted
	if interactive() {
		note := "仅安装或更新 RustDeskRev，保留现有 Rev 配置。"
		if j.Original != "" {
			note = "将停止原版服务，迁移设备身份、历史、权限和正式线路。\n保留原版文件和现有 Rev 的回滚副本。"
		}
		state := "保持后台服务停用"
		if want.Installed && want.Running {
			state = "将启动可接受远程连接的后台服务"
		}
		if message(fmt.Sprintf("%s\n\n%s\n%s。请先结束远程会话并保存工作。\n\n目标目录权限会单独保护。确认继续？", j.Target, note, state), windows.MB_YESNO|windows.MB_DEFBUTTON2) != 6 {
			return nil
		}
	}
	values, err := registryChanges(j.Target)
	if err != nil {
		return err
	}
	j.Registry, err = snapshotRegistry(values)
	if err != nil {
		return err
	}
	files, err := programPlan(j.Target, j.ID, !*dryRun)
	if err != nil {
		return err
	}
	if *dryRun {
		fmt.Printf("%s %s, path=%s, existing=%t, service=%t, migration=%t, preflight passed, no changes\n",
			operation, version, j.Target, existing, want.Running, j.Original != "")
		return nil
	}
	if err = createSafeDirectory(files.Staged, false); err != nil {
		return err
	}
	if err = bundle(files.Staged); err != nil {
		return err
	}
	j.Changes = append(j.Changes, files)
	if err := prepareLinks(&j, existing, want, dir); err != nil {
		return err
	}
	// Do not overwrite a concurrent service policy change while the user was confirming.
	if current, e := serviceInfo(m, product, filepath.Join(j.Target, executable)); e != nil || current != j.Before {
		return errors.New("服务状态已变化，请重试")
	}
	if err = snapshotResume(&j, desired(&j, existing), existing); err != nil {
		return err
	}
	if want != j.Resume.Wanted {
		return errors.New("服务设置已变化，请重试")
	}
	// Save the intent before the first service change. Profiles are staged
	// only after shutdown, then we persist the complete plan before any rename.
	if err = saveRecord(dir, j.ID+".json", &j); err != nil {
		return err
	}
	if err = saveRecord(dir, "active.json", &j); err != nil {
		return err
	}
	err = install(dir, m, &j, values, want)
	if err != nil {
		if recovery := recoverInstall(dir, m, &j); recovery != nil {
			return fmt.Errorf("更新中断 %v\n未能完成恢复 %v\n请保留恢复文件并使用同一工具 --rollback 重试", err, recovery)
		}
		return fmt.Errorf("更新失败，已恢复到之前的状态。%w", err)
	}
	// Historical links are moved only after commit, so a failed upgrade
	// cannot invalidate the previous installer's rollback.
	if err := archiveOldLinks(dir, &j); err != nil {
		fmt.Fprintln(os.Stderr, "历史快捷方式未全部归档，请保留恢复记录", err)
	}
	text := "安装完成。"
	if health == readyOnline {
		text += "服务已注册。"
	} else if health == readyWaiting {
		text += "服务正在等待注册，网络恢复后会继续连接。"
	}
	if !restoreUI(dir, &j) {
		text += "部分窗口未恢复，请从开始菜单打开。"
	}
	return success(text)
}

func success(text string) error {
	if interactive() {
		message(text, windows.MB_ICONINFORMATION)
	} else {
		fmt.Println(text)
	}
	return nil
}

func install(dir string, m *mgr.Mgr, j *Journal, values []RegistryValue, want Service) error {
	if err := stopLegacy(m, j); err != nil {
		return err
	}
	if err := stopInstalled(m, product, filepath.Join(j.Target, executable), false); err != nil {
		return err
	}
	if err := prepareLegacy(j); err != nil {
		return err
	}
	if err := saveRecord(dir, j.ID+".json", j); err != nil {
		return err
	}
	if err := saveRecord(dir, "active.json", j); err != nil {
		return err
	}
	for _, c := range j.Changes {
		if err := checkLocal(c.Live); err != nil {
			return err
		}
		if err := c.apply(); err != nil {
			return err
		}
	}
	if err := protected(j.Target, false); err != nil {
		return err
	}
	if err := writeRegistry(values); err != nil {
		return err
	}
	var err error
	health, err = restoreBackground(dir, m, j, want, j.Original != "" && !*offline)
	if err != nil {
		return err
	}
	if j.Original != "" {
		if err := verifyLegacy(dir, j); err != nil {
			return err
		}
		if err := saveRecord(dir, "migrated.json", j); err != nil {
			return err
		}
	}
	return saveRecord(dir, j.ID+".complete", j)
}

func recoverInstall(dir string, m *mgr.Mgr, j *Journal) error {
	if err := verifyDirectory(filepath.Dir(j.Target), false, true); err != nil {
		return err
	}
	if err := j.validateRestore(); err != nil {
		return err
	}
	if err := checkLocal(j.Target); err != nil {
		return err
	}
	if err := stopInstalled(m, product, filepath.Join(j.Target, executable), false); err != nil {
		return err
	}
	for _, c := range j.Changes {
		for _, p := range []string{c.Live, c.Staged, c.Saved, c.Displaced} {
			if err := checkLocal(p); err != nil {
				return err
			}
		}
	}
	if err := j.restoreFiles(); err != nil {
		return err
	}
	if err := writeRegistry(j.Registry); err != nil {
		return err
	}
	if err := j.validateRestore(); err != nil {
		return err
	}
	before := j.Before
	if j.Resume != nil && j.Original == "" && before.Installed {
		before = j.Resume.Wanted
	}
	if _, err := restoreBackground(dir, m, j, before, false); err != nil {
		return err
	}
	if err := restoreLegacy(m, j); err != nil {
		return err
	}
	if j.Original != "" {
		path := filepath.Join(dir, "migrated.json")
		if marker, e := readRecord(dir, "migrated.json"); e == nil && marker.ID == j.ID {
			if err := os.Rename(path, filepath.Join(dir, j.ID+".migration-undone")); err != nil {
				return err
			}
		} else if e != nil && !errors.Is(e, os.ErrNotExist) {
			return e
		}
	}
	restoreUI(dir, j)
	return finishRecovery(dir, j)
}

func lockParent(path string) (windows.Handle, error) {
	dir, err := windows.UTF16PtrFromString(filepath.Dir(path))
	if err != nil {
		return 0, err
	}
	return windows.CreateFile(dir, windows.FILE_READ_ATTRIBUTES, windows.FILE_SHARE_READ|windows.FILE_SHARE_WRITE, nil, windows.OPEN_EXISTING, windows.FILE_FLAG_BACKUP_SEMANTICS, 0)
}
