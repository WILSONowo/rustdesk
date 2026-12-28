// Snapshot only exact installed app roles. No arbitrary arguments, environment,
// desktop handles, or credentials are carried across an installation.
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"golang.org/x/sys/windows"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"syscall"
	"time"
	"unsafe"
)

func desktopIdentity(t windows.Token) (DesktopIntent, error) {
	var d DesktopIntent
	var n uint32
	if err := windows.GetTokenInformation(t, windows.TokenSessionId, (*byte)(unsafe.Pointer(&d.Session)), 4, &n); err != nil {
		return d, err
	}
	u, err := t.GetTokenUser()
	if err != nil {
		return d, err
	}
	// TOKEN_STATISTICS starts with TokenId and AuthenticationId. A reused
	// session number after logoff must not inherit the previous desktop.
	var stats [128]byte
	if err = windows.GetTokenInformation(t, windows.TokenStatistics, &stats[0], 128, &n); err != nil || n < 16 {
		return d, errors.New("unknown logon")
	}
	hash := sha256.Sum256(append([]byte(u.User.Sid.String()), stats[8:16]...))
	d.Login = hex.EncodeToString(hash[:])
	return d, nil
}

func installedRole(h windows.Handle, exe string) (string, bool) {
	var path [32768]uint16
	n := uint32(len(path))
	if windows.QueryFullProcessImageName(h, 0, &path[0], &n) != nil || !strings.EqualFold(windows.UTF16ToString(path[:n]), exe) {
		return "", false
	}
	// Query only this app's process command line, without reading process memory.
	var buf [65536]byte
	var used uint32
	if windows.NtQueryInformationProcess(h, 60, unsafe.Pointer(&buf[0]), uint32(len(buf)), &used) != nil || used > uint32(len(buf)) || used < 16 {
		return "", false
	}
	header := (*windows.NTUnicodeString)(unsafe.Pointer(&buf[0]))
	start := uintptr(unsafe.Pointer(&buf[0]))
	ptr := uintptr(unsafe.Pointer(header.Buffer))
	size := uintptr(header.Length)
	if size == 0 || size%2 != 0 || ptr < start || ptr-start > uintptr(used) || size > uintptr(used)-(ptr-start) {
		return "", false
	}
	args, err := windows.DecomposeCommandLine(windows.UTF16ToString(unsafe.Slice(header.Buffer, int(size/2))))
	if err != nil || len(args) < 1 || len(args) > 2 {
		return "", false
	}
	if len(args) == 1 {
		return "main", true
	}
	switch args[1] {
	case "--tray", "--server":
		return args[1], true
	}
	return "", false
}

func processes(exe string) ([]DesktopIntent, bool, error) {
	var list []DesktopIntent
	server := false
	snap, err := windows.CreateToolhelp32Snapshot(windows.TH32CS_SNAPPROCESS, 0)
	if err != nil {
		return nil, false, err
	}
	defer windows.CloseHandle(snap)
	var e windows.ProcessEntry32
	e.Size = uint32(unsafe.Sizeof(e))
	for err = windows.Process32First(snap, &e); err == nil; err = windows.Process32Next(snap, &e) {
		if !strings.EqualFold(windows.UTF16ToString(e.ExeFile[:]), filepath.Base(exe)) {
			continue
		}
		func() {
			h, err := windows.OpenProcess(windows.PROCESS_QUERY_LIMITED_INFORMATION, false, e.ProcessID)
			if err != nil {
				return
			}
			defer windows.CloseHandle(h)
			role, ok := installedRole(h, exe)
			if !ok {
				return
			}
			var tok windows.Token
			if windows.OpenProcessToken(h, windows.TOKEN_QUERY, &tok) != nil {
				return
			}
			defer tok.Close()
			if role == "--server" {
				u, err := tok.GetTokenUser()
				server = server || err == nil && u.User.Sid.IsWellKnown(windows.WinLocalSystemSid)
				return
			}
			d, err := desktopIdentity(tok)
			if err != nil || d.Session == 0 {
				return
			}
			d.Tray = role == "--tray"
			d.Main = role == "main"
			list = mergeDesktop(list, d)
		}()
	}
	if !errors.Is(err, windows.ERROR_NO_MORE_FILES) {
		return nil, false, err
	}
	return list, server, nil
}
func mergeDesktop(list []DesktopIntent, d DesktopIntent) []DesktopIntent {
	if d.Login == "" || d.Session == 0 || !d.Tray && !d.Main {
		return list
	}
	for i, s := range list {
		if s.Login == d.Login && s.Session == d.Session {
			list[i].Tray = s.Tray || d.Tray
			list[i].Main = s.Main || d.Main
			return list
		}
	}
	if len(list) >= 64 {
		return list
	}
	return append(list, d)
}
func missingDesktop(want DesktopIntent, live []DesktopIntent) DesktopIntent {
	for _, p := range live {
		if p.Login == want.Login && p.Session == want.Session {
			want.Tray = want.Tray && !p.Tray
			want.Main = want.Main && !p.Main
		}
	}
	return want
}

// Some local Administrator accounts have no split token. Only restrict the
// caller's own token (or the OS-provided token of the same logged-in user).
// Never use the elevated token itself as a fallback.
func mediumUser(t windows.Token) bool {
	var buf [256]byte
	var n uint32
	if windows.GetTokenInformation(t, windows.TokenIntegrityLevel, &buf[0], uint32(len(buf)), &n) != nil || !(*windows.Tokenmandatorylabel)(unsafe.Pointer(&buf[0])).Label.Sid.IsWellKnown(windows.WinMediumLabelSid) {
		return false
	}
	groups, err := t.GetTokenGroups()
	if err != nil {
		return false
	}
	for _, g := range groups.AllGroups() {
		if g.Sid.IsWellKnown(windows.WinBuiltinAdministratorsSid) && g.Attributes&windows.SE_GROUP_USE_FOR_DENY_ONLY == 0 {
			return false
		}
	}
	return true
}
func limitedDesktopToken(t windows.Token) (windows.Token, error) {
	admin, err := windows.CreateWellKnownSid(windows.WinBuiltinAdministratorsSid)
	if err != nil {
		return 0, err
	}
	medium, err := windows.CreateWellKnownSid(windows.WinMediumLabelSid)
	if err != nil {
		return 0, err
	}
	deny := windows.SIDAndAttributes{Sid: admin}
	var out windows.Token
	const disableMaxPrivilege, luaToken = 1, 4
	proc := windows.NewLazySystemDLL("advapi32.dll").NewProc("CreateRestrictedToken")
	ok, _, e := proc.Call(uintptr(t), disableMaxPrivilege|luaToken, 1, uintptr(unsafe.Pointer(&deny)), 0, 0, 0, 0, uintptr(unsafe.Pointer(&out)))
	runtime.KeepAlive(admin)
	if ok == 0 {
		return 0, e
	}
	label := windows.Tokenmandatorylabel{Label: windows.SIDAndAttributes{Sid: medium, Attributes: windows.SE_GROUP_INTEGRITY}}
	err = windows.SetTokenInformation(out, windows.TokenIntegrityLevel, (*byte)(unsafe.Pointer(&label)), label.Size())
	runtime.KeepAlive(medium)
	if err != nil || !mediumUser(out) {
		out.Close()
		if err != nil {
			return 0, err
		}
		return 0, errors.New("unsafe desktop token")
	}
	return out, nil
}
func sameLogin(t windows.Token, want DesktopIntent) bool {
	d, err := desktopIdentity(t)
	return err == nil && d.Session != 0 && d.Session == want.Session && d.Login == want.Login
}
func userToken(want DesktopIntent) (windows.Token, error) {
	var t windows.Token
	owner, err := ownerID()
	if err != nil {
		return 0, err
	}
	if owner == "S-1-5-18" {
		err = windows.WTSQueryUserToken(want.Session, &t)
	} else {
		err = windows.OpenProcessToken(windows.CurrentProcess(), windows.TOKEN_ADJUST_DEFAULT|windows.TOKEN_DUPLICATE|windows.TOKEN_QUERY|windows.TOKEN_ASSIGN_PRIMARY, &t)
	}
	if err != nil {
		return 0, err
	}
	if sameLogin(t, want) && mediumUser(t) && !t.IsElevated() {
		return t, nil
	}
	defer t.Close()
	if linked, e := t.GetLinkedToken(); e == nil {
		if sameLogin(linked, want) && mediumUser(linked) && !linked.IsElevated() {
			return linked, nil
		}
		linked.Close()
	}
	if !sameLogin(t, want) {
		return 0, errors.New("changed login")
	}
	restricted, e := limitedDesktopToken(t)
	if e != nil {
		return 0, e
	}
	if !sameLogin(restricted, want) {
		restricted.Close()
		return 0, errors.New("changed login")
	}
	return restricted, nil
}
func failedDesktop(dir, id, reason string, err error) bool {
	var code syscall.Errno
	if errors.As(err, &code) {
		reason += "-" + strconv.FormatUint(uint64(code), 10)
	}
	phase(dir, id, "desktop-"+reason, time.Now())
	return false
}
func launchDesktop(dir, id, exe string, d DesktopIntent) bool {
	tok, err := userToken(d)
	if err != nil {
		return failedDesktop(dir, id, "token", err)
	}
	defer tok.Close()
	env, err := tok.Environ(false)
	if err != nil {
		return failedDesktop(dir, id, "environment", err)
	}
	for _, tray := range []bool{true, false} {
		live, _, e := processes(exe)
		if e != nil {
			return failedDesktop(dir, id, "snapshot", e)
		}
		remaining := missingDesktop(d, live)
		if tray && !remaining.Tray || !tray && !remaining.Main {
			continue
		}
		args := []string{}
		if tray {
			args = []string{"--tray"}
		}
		cmd := exec.Command(exe, args...)
		cmd.Dir = filepath.Dir(exe)
		cmd.Env = env
		cmd.SysProcAttr = &syscall.SysProcAttr{Token: syscall.Token(tok)}
		if e := cmd.Start(); e != nil {
			return failedDesktop(dir, id, "launch", e)
		}
		cmd.Process.Release()
	}
	time.Sleep(900 * time.Millisecond)
	live, _, e := processes(exe)
	left := missingDesktop(d, live)
	if e != nil || left.Main || left.Tray {
		return failedDesktop(dir, id, "missing", e)
	}
	return true
}
