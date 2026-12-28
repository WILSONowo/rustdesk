package main

import (
	"context"
	"errors"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc"
	"golang.org/x/sys/windows/svc/mgr"
)

func serviceInfo(m *mgr.Mgr, name, exe string) (Service, error) {
	var state Service
	s, err := m.OpenService(name)
	if errors.Is(err, windows.ERROR_SERVICE_DOES_NOT_EXIST) {
		return state, nil
	}
	if err != nil {
		return state, err
	}
	defer s.Close()
	cfg, err := s.Config()
	if err != nil {
		return state, err
	}
	args, err := windows.DecomposeCommandLine(cfg.BinaryPathName)
	if err != nil || len(args) != 2 || !strings.EqualFold(args[0], exe) || args[1] != "--service" ||
		!strings.EqualFold(cfg.ServiceStartName, "LocalSystem") || cfg.ServiceType != windows.SERVICE_WIN32_OWN_PROCESS {
		return state, errors.New("服务命令或账户与标准安装不符，已停止")
	}
	st, err := s.Query()
	if err != nil {
		return state, err
	}
	if st.State != svc.Running && st.State != svc.Stopped {
		return state, errors.New("服务正在切换状态，稍后重试")
	}
	return Service{true, st.State == svc.Running, cfg.StartType, exe}, nil
}

func waitService(s *mgr.Service, target svc.State) error {
	limit := time.Now().Add(30 * time.Second)
	for time.Now().Before(limit) {
		status, err := s.Query()
		if err != nil {
			return err
		}
		if status.State == target {
			return nil
		}
		time.Sleep(200 * time.Millisecond)
	}
	return errors.New("服务未在规定时间内完成切换")
}

func stopInstalled(m *mgr.Mgr, name, exe string, disable bool) error {
	state, err := serviceInfo(m, name, exe)
	if err != nil {
		return err
	}
	if state.Installed {
		s, err := m.OpenService(name)
		if err != nil {
			return err
		}
		defer s.Close()
		if disable {
			if err := setStart(s, mgr.StartDisabled); err != nil {
				return err
			}
		}
		if state.Running {
			if _, err := s.Control(svc.Stop); err != nil && !errors.Is(err, windows.ERROR_SERVICE_NOT_ACTIVE) {
				return err
			}
			if err := waitService(s, svc.Stopped); err != nil {
				return err
			}
		}
	}
	return stopChildren(exe)
}

func stopChildren(exe string) error {
	snap, err := windows.CreateToolhelp32Snapshot(windows.TH32CS_SNAPPROCESS, 0)
	if err != nil {
		return err
	}
	defer windows.CloseHandle(snap)
	entry := windows.ProcessEntry32{}
	entry.Size = uint32(unsafe.Sizeof(entry))
	for err = windows.Process32First(snap, &entry); err == nil; err = windows.Process32Next(snap, &entry) {
		if !strings.EqualFold(windows.UTF16ToString(entry.ExeFile[:]), filepath.Base(exe)) {
			continue
		}
		if e := stopOne(entry.ProcessID, exe); e != nil {
			return e
		}
	}
	if errors.Is(err, windows.ERROR_NO_MORE_FILES) {
		return nil
	}
	return err
}

// Set only by the native recovery tool to exclude the running install source.
var nativeSource string

func stopOne(pid uint32, target string) error {
	handle, err := windows.OpenProcess(windows.PROCESS_QUERY_LIMITED_INFORMATION|windows.SYNCHRONIZE|windows.PROCESS_TERMINATE, false, pid)
	if errors.Is(err, windows.ERROR_INVALID_PARAMETER) {
		return nil
	}
	if err != nil {
		return err
	}
	defer windows.CloseHandle(handle)
	var buf [32768]uint16
	n := uint32(len(buf))
	if err := windows.QueryFullProcessImageName(handle, 0, &buf[0], &n); err != nil {
		return err
	}
	if !strings.EqualFold(windows.UTF16ToString(buf[:n]), target) {
		if nativeSource != "" && strings.EqualFold(windows.UTF16ToString(buf[:n]), nativeSource) {
			return nil
		}
		return errors.New("请先退出其他目录运行的同名客户端")
	}
	if err := windows.TerminateProcess(handle, 0); err != nil {
		if res, _ := windows.WaitForSingleObject(handle, 100); res == windows.WAIT_OBJECT_0 {
			return nil
		}
		return err
	}
	if res, err := windows.WaitForSingleObject(handle, 10000); err != nil || res != windows.WAIT_OBJECT_0 {
		return errors.New("无法停止现有程序")
	}
	return nil
}
func setStart(s *mgr.Service, start uint32) error {
	return windows.ChangeServiceConfig(s.Handle, windows.SERVICE_NO_CHANGE, start, windows.SERVICE_NO_CHANGE, nil, nil, nil, nil, nil, nil, nil)
}

func setService(m *mgr.Mgr, name string, want Service) error {
	s, err := m.OpenService(name)
	if errors.Is(err, windows.ERROR_SERVICE_DOES_NOT_EXIST) {
		if !want.Installed {
			return nil
		}
		s, err = m.CreateService(name, want.Image, mgr.Config{StartType: want.Start, DisplayName: name + " Service", ErrorControl: mgr.ErrorNormal}, "--service")
	}
	if err != nil {
		return err
	}
	defer s.Close()
	if !want.Installed {
		return s.Delete()
	}
	if err := setStart(s, want.Start); err != nil {
		return err
	}
	if want.Running {
		if err := s.Start(); err != nil && !errors.Is(err, windows.ERROR_SERVICE_ALREADY_RUNNING) {
			return err
		}
		if err := waitService(s, svc.Running); err != nil {
			return err
		}
	}
	return nil
}

// Only probe a verified installed tree, never an executable supplied via an argument.
func probe(exe string) int {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, exe, "--rev-ready")
	cmd.Dir = filepath.Dir(exe)
	cmd.SysProcAttr = hidden()
	_ = cmd.Run()
	if cmd.ProcessState == nil {
		return 18
	}
	return cmd.ProcessState.ExitCode()
}
