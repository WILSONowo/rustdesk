package main

import (
	"encoding/binary"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"syscall"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
)

func hidden() *syscall.SysProcAttr { return &syscall.SysProcAttr{HideWindow: true} }

var buildDate string

func registryChanges(dest string) ([]RegistryValue, error) {
	var major, minor, patch uint16
	if _, err := fmt.Sscanf(version, "%d.%d.%d", &major, &minor, &patch); err != nil ||
		fmt.Sprintf("%d.%d.%d", major, minor, patch) != version {
		return nil, errors.New("invalid installer product version")
	}
	if _, err := time.Parse("2006-01-02T15:04:05Z", buildDate); err != nil {
		return nil, errors.New("invalid installer build date")
	}
	exe := filepath.Join(dest, executable)
	str := func(p, n, v string) RegistryValue {
		data, _ := windows.UTF16FromString(v)
		b := make([]byte, len(data)*2)
		for i, c := range data {
			binary.LittleEndian.PutUint16(b[i*2:], c)
		}
		return RegistryValue{p, n, true, registry.SZ, b}
	}
	key := uninstall + product
	number := func(n string, v uint16) RegistryValue {
		return RegistryValue{key, n, true, registry.DWORD, binary.LittleEndian.AppendUint32(nil, uint32(v))}
	}
	return []RegistryValue{
		str(key, "InstallLocation", dest), str(key, "DisplayName", product), str(key, "Publisher", product),
		str(key, "DisplayIcon", exe), str(key, "DisplayVersion", version), str(key, "Version", version), str(key, "RevProductVersion", version),
		str(key, "BuildDate", buildDate),
		number("VersionMajor", major), number("VersionMinor", minor), number("VersionBuild", patch),
		str(key, "UninstallString", `"`+exe+`" --uninstall`),
		number("WindowsInstaller", 0),
		str(protocol, "", "URL:"+product), str(protocol, "URL Protocol", ""),
		str(protocol+`\shell\open\command`, "", `"`+exe+`" "%1"`),
	}, nil
}

func snapshotRegistry(values []RegistryValue) ([]RegistryValue, error) {
	result := make([]RegistryValue, 0, len(values))
	for _, v := range values {
		old := RegistryValue{Path: v.Path, Name: v.Name}
		k, err := registry.OpenKey(registry.LOCAL_MACHINE, v.Path, registry.READ|registry.WOW64_64KEY)
		if err == nil {
			buf := make([]byte, 8192)
			n, kind, e := k.GetValue(v.Name, buf)
			k.Close()
			err = e
			if e == nil {
				old.Kind = kind
				old.Value = buf[:n]
				old.Present = true
			}
		}
		if err != nil && !errors.Is(err, registry.ErrNotExist) {
			return nil, err
		}
		result = append(result, old)
	}
	return result, nil
}

func writeRegistry(values []RegistryValue) error {
	for _, v := range values {
		var k registry.Key
		var err error
		if v.Present {
			k, _, err = registry.CreateKey(registry.LOCAL_MACHINE, v.Path, registry.SET_VALUE|registry.WOW64_64KEY)
		} else {
			k, err = registry.OpenKey(registry.LOCAL_MACHINE, v.Path, registry.SET_VALUE|registry.WOW64_64KEY)
			if errors.Is(err, registry.ErrNotExist) {
				continue
			}
		}
		if err != nil {
			return err
		}
		if v.Present {
			name, e := windows.UTF16PtrFromString(v.Name)
			if e != nil {
				k.Close()
				return e
			}
			var data *byte
			if len(v.Value) > 0 {
				data = &v.Value[0]
			}
			code, _, _ := regSet.Call(uintptr(k), uintptr(unsafe.Pointer(name)), 0, uintptr(v.Kind), uintptr(unsafe.Pointer(data)), uintptr(len(v.Value)))
			if code != 0 {
				err = syscall.Errno(code)
			}
		} else {
			err = k.DeleteValue(v.Name)
			if errors.Is(err, registry.ErrNotExist) {
				err = nil
			}
		}
		k.Close()
		if err != nil {
			return err
		}
	}
	return nil
}

var regSet = windows.NewLazySystemDLL("advapi32.dll").NewProc("RegSetValueExW")
var createInstance = windows.NewLazySystemDLL("ole32.dll").NewProc("CoCreateInstance")

type iface struct{ table *[21]uintptr }

//go:uintptrescapes
func (i *iface) invoke(index int, args ...uintptr) error {
	ret, _, _ := syscall.SyscallN(i.table[index], append([]uintptr{uintptr(unsafe.Pointer(i))}, args...)...)
	if int32(ret) < 0 {
		return fmt.Errorf("shell link HRESULT %x", ret)
	}
	return nil
}

// Use IShellLinkW and IPersistFile directly, without a shell command.
func shortcut(path, exe, args string) error {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	if err := windows.CoInitializeEx(0, windows.COINIT_APARTMENTTHREADED); err != nil && !errors.Is(err, syscall.Errno(1)) {
		return err
	}
	defer windows.CoUninitialize()
	class := windows.GUID{Data1: 0x21401, Data4: [8]byte{0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
	iid := class
	iid.Data1 = 0x214f9
	persist := class
	persist.Data1 = 0x10b
	var link, file *iface
	hr, _, _ := createInstance.Call(uintptr(unsafe.Pointer(&class)), 0, 1, uintptr(unsafe.Pointer(&iid)), uintptr(unsafe.Pointer(&link)))
	if int32(hr) < 0 || link == nil {
		return errors.New("无法创建系统快捷方式")
	}
	defer link.invoke(2)
	data, err := windows.UTF16PtrFromString(exe)
	if err != nil {
		return err
	}
	if err := link.invoke(20, uintptr(unsafe.Pointer(data))); err != nil {
		return err
	}
	if args != "" {
		arg, err := windows.UTF16PtrFromString(args)
		if err != nil {
			return err
		}
		if err = link.invoke(11, uintptr(unsafe.Pointer(arg))); err != nil {
			return err
		}
	}
	if err = link.invoke(0, uintptr(unsafe.Pointer(&persist)), uintptr(unsafe.Pointer(&file))); err != nil {
		return err
	}
	defer file.invoke(2)
	p, err := windows.UTF16PtrFromString(path)
	if err != nil {
		return err
	}
	return file.invoke(6, uintptr(unsafe.Pointer(p)), 1)
}

func addLink(j *Journal, path, args string, remove bool) error {
	if err := checkLocal(path); err != nil {
		return err
	}
	c, err := plan(path, j.ID, remove)
	if err != nil {
		return err
	}
	if remove && !c.HadOriginal {
		return nil
	}
	if !remove {
		c.Staged += ".lnk"
		if ok, err := exists(c.Staged); ok || err != nil {
			return errors.New("快捷方式暂存冲突")
		}
		if err := shortcut(c.Staged, filepath.Join(j.Target, executable), args); err != nil {
			return err
		}
		if _, err := os.Stat(c.Staged); err != nil {
			return err
		}
	}
	j.Changes = append(j.Changes, c)
	return nil
}

func prepareLinks(j *Journal, existing bool, service Service) error {
	menu, err := known(windows.FOLDERID_CommonPrograms)
	if err != nil {
		return err
	}
	desktop, err := known(windows.FOLDERID_PublicDesktop)
	if err != nil {
		return err
	}
	startup, err := known(windows.FOLDERID_CommonStartup)
	if err != nil {
		return err
	}
	menu = filepath.Join(menu, product)
	if err = checkLocal(menu); err != nil {
		return err
	}
	if err = os.MkdirAll(menu, 0755); err != nil {
		return err
	}
	if err = addLink(j, filepath.Join(menu, product+".lnk"), "", false); err != nil {
		return err
	}
	desk := filepath.Join(desktop, product+".lnk")
	tray := filepath.Join(startup, product+" Tray.lnk")
	if ok, err := exists(desk); err != nil {
		return err
	} else if !existing || ok {
		if err = addLink(j, desk, "", false); err != nil {
			return err
		}
	}
	if ok, err := exists(tray); err != nil {
		return err
	} else if !existing || ok || j.Original != "" {
		if err = addLink(j, tray, "--tray", !service.Installed || service.Start == windows.SERVICE_DISABLED); err != nil {
			return err
		}
	}
	return nil
}
