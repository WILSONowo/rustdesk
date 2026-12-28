package main

import (
	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc/mgr"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestServicePolicy(t *testing.T) {
	root := t.TempDir()
	dir := filepath.Join(root, `ServiceProfiles\LocalService\AppData\Roaming`, product, "config")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	id := "enc_id='synthetic'\nkey_pair=[[" + strings.Repeat("1,", 64) + "],[" + strings.Repeat("2,", 32) + "]]\n"
	if e := os.WriteFile(filepath.Join(dir, product+".toml"), []byte(id), 0600); e != nil {
		t.Fatal(e)
	}
	for _, stop := range []string{"Y", "N", ""} {
		if e := os.WriteFile(filepath.Join(dir, product+"2.toml"), []byte("[options]\nstop-service='"+stop+"'\n"), 0600); e != nil {
			t.Fatal(e)
		}
		policy, err := servicePolicy(root)
		if err != nil || !policy.known {
			t.Fatal(err)
		}
		for _, installed := range []bool{false, true} {
			for _, running := range []bool{false, true} {
				for _, start := range []uint32{mgr.StartAutomatic, mgr.StartManual, mgr.StartDisabled} {
					orig := Service{installed, running, start, "dummy"}
					got := planned(orig, policy)
					if got.Running != (installed && stop != "Y" && start != mgr.StartDisabled && (running || stop == "N" && start == mgr.StartAutomatic)) || got.Start != start {
						t.Fatal(got)
					}
				}
			}
		}
	}
	if e := os.WriteFile(filepath.Join(dir, product+".toml"), []byte("broken"), 0600); e != nil {
		t.Fatal(e)
	}
	if _, err := servicePolicy(root); err == nil {
		t.Fatal("accepted unknown identity")
	}
}
func TestHealthTransitions(t *testing.T) {
	var s stability
	for _, tc := range []struct {
		code   int
		server bool
		want   string
	}{
		{16, false, readyFailed}, {16, true, readyFailed}, {18, true, readyFailed},
		{17, true, readyFailed}, {17, true, readyFailed}, {17, true, readyWaiting},
		{16, true, readyWaiting}, {16, true, readyOnline}, {18, true, readyFailed},
	} {
		if s.observe(tc.code, tc.server) != tc.want {
			t.Fatal(tc)
		}
	}
}
func TestDesktopRoles(t *testing.T) {
	list := mergeDesktop(nil, DesktopIntent{Session: 1, Login: "test", Tray: true})
	list = mergeDesktop(list, DesktopIntent{Session: 1, Login: "test", Main: true})
	list = mergeDesktop(list, DesktopIntent{Session: 0, Login: "test", Tray: true})
	if len(list) != 1 || !list[0].Tray || !list[0].Main {
		t.Fatal(list)
	}
	if d := missingDesktop(list[0], list); d.Main || d.Tray {
		t.Fatal("duplicate start")
	}
	if d := missingDesktop(DesktopIntent{Session: 1, Login: "new", Main: true}, list); !d.Main {
		t.Fatal("session reuse")
	}
	exe, e := os.Executable()
	if e != nil {
		t.Fatal(e)
	}
	if _, ok := installedRole(windows.CurrentProcess(), exe+".other"); ok {
		t.Fatal("path mismatch")
	}
}

func TestInstalledRoles(t *testing.T) {
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, arg := range []string{"--tray", "--server", "", "--unrelated"} {
		args := []string{}
		if arg != "" {
			args = []string{arg}
		}
		cmd := exec.Command(exe, args...)
		cmd.Env = append(os.Environ(), "REV_HELPER_TEST=1")
		if e := cmd.Start(); e != nil {
			t.Fatal(e)
		}
		h, e := windows.OpenProcess(windows.PROCESS_QUERY_LIMITED_INFORMATION, false, uint32(cmd.Process.Pid))
		if e != nil {
			t.Fatal(e)
		}
		role, ok := installedRole(h, exe)
		windows.CloseHandle(h)
		cmd.Process.Kill()
		cmd.Wait()
		if arg == "--unrelated" {
			if ok {
				t.Fatal("accepted unrelated command")
			}
			continue
		}
		if arg == "" {
			arg = "main"
		}
		if !ok || role != arg {
			t.Fatalf("role %q mismatch (%q,%t)", arg, role, ok)
		}
	}
}
func init() {
	if os.Getenv("REV_HELPER_TEST") == "1" {
		time.Sleep(3 * time.Second)
		os.Exit(0)
	}
}

func TestLimitedDesktop(t *testing.T) {
	var tok windows.Token
	if err := windows.OpenProcessToken(windows.CurrentProcess(), windows.TOKEN_ASSIGN_PRIMARY|windows.TOKEN_ADJUST_DEFAULT|windows.TOKEN_DUPLICATE|windows.TOKEN_QUERY, &tok); err != nil {
		t.Fatal(err)
	}
	defer tok.Close()
	d, err := desktopIdentity(tok)
	if err != nil {
		t.Fatal(err)
	}
	if d.Session == 0 {
		t.Skip("requires interactive account")
	}
	child, err := limitedDesktopToken(tok)
	if err != nil {
		t.Fatal(err)
	}
	defer child.Close()
	if !mediumUser(child) || !sameLogin(child, d) {
		t.Fatal("unsafe user")
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestRestrictedChild$")
	cmd.Env = append(os.Environ(), "REV_TEST_LIMITED=1")
	cmd.SysProcAttr = &syscall.SysProcAttr{Token: syscall.Token(child)}
	if output, e := cmd.CombinedOutput(); e != nil {
		t.Fatalf("restricted test: %v %s", e, output)
	}
	d.Login = "other"
	if sameLogin(child, d) {
		t.Fatal("login changed")
	}
}
func TestRestrictedChild(t *testing.T) {
	if os.Getenv("REV_TEST_LIMITED") == "1" && !mediumUser(windows.GetCurrentProcessToken()) {
		t.Fatal("unexpected child rights")
	}
}
func TestPendingDesktop(t *testing.T) {
	dir := t.TempDir()
	if pendingDesktop(dir, "test") {
		t.Fatal("missing")
	}
	phase(dir, "test", "desktop-incomplete", time.Now())
	if !pendingDesktop(dir, "test") {
		t.Fatal("lost recovery")
	}
	phase(dir, "test", "desktop-restored", time.Now())
	if pendingDesktop(dir, "test") {
		t.Fatal("replayed")
	}
}
