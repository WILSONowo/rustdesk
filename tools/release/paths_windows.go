package main

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"unsafe"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
)

const uninstall = `SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\`
const protocol = `SOFTWARE\Classes\rustdeskrev`

func known(key *windows.KNOWNFOLDERID) (string, error) {
	return windows.KnownFolderPath(key, 0)
}
func singleFile(f *os.File) bool {
	var inf windows.ByHandleFileInformation
	return windows.GetFileInformationByHandle(windows.Handle(f.Fd()), &inf) == nil && inf.NumberOfLinks == 1 && inf.FileAttributes&windows.FILE_ATTRIBUTE_REPARSE_POINT == 0
}
func ownerID() (string, error) {
	u, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return "", err
	}
	return u.User.Sid.String(), nil
}
func checkLocal(path string) error {
	if !filepath.IsAbs(path) || len(filepath.VolumeName(path)) != 2 || filepath.Clean(path) != path || len(path) < 4 ||
		strings.ContainsAny(path[2:], ":\"<>|*?%\r\n") || !filepath.IsLocal(path[3:]) {
		return errors.New("需要独立的本地绝对路径")
	}
	for _, p := range strings.Split(path[3:], `\`) {
		if strings.HasSuffix(p, ".") || strings.HasSuffix(p, " ") {
			return errors.New("无效的路径")
		}
	}
	for p := path; len(p) > 3; p = filepath.Dir(p) {
		u, err := windows.UTF16PtrFromString(p)
		if err != nil {
			return err
		}
		a, err := windows.GetFileAttributes(u)
		if errors.Is(err, windows.ERROR_PATH_NOT_FOUND) || errors.Is(err, windows.ERROR_FILE_NOT_FOUND) {
			continue
		}
		if err != nil {
			return err
		}
		if a&windows.FILE_ATTRIBUTE_REPARSE_POINT != 0 {
			return errors.New("拒绝通过链接或联接操作")
		}
	}
	return nil
}

func trusted(sid *windows.SID) bool {
	return sid != nil && (sid.IsWellKnown(windows.WinBuiltinAdministratorsSid) || sid.IsWellKnown(windows.WinLocalSystemSid) ||
		sid.String() == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464")
}

// Refuse paths where a non-administrator can replace service files or journals.
func protected(path string, private bool) error {
	return verifyDirectory(path, private, false)
}

func verifyDirectory(path string, private, parent bool) error {
	if err := checkLocal(path); err != nil {
		return err
	}
	sd, err := windows.GetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.OWNER_SECURITY_INFORMATION|windows.DACL_SECURITY_INFORMATION)
	if err != nil {
		return err
	}
	who, _, err := sd.Owner()
	if err != nil || !trusted(who) {
		return fmt.Errorf("非管理员拥有目录 %s", path)
	}
	acl, _, err := sd.DACL()
	if err != nil || acl == nil {
		return errors.New("目录缺少访问控制")
	}
	for i := uint32(0); i < uint32(acl.AceCount); i++ {
		var ace *windows.ACCESS_ALLOWED_ACE
		if err := windows.GetAce(acl, i, &ace); err != nil {
			return err
		}
		if ace.Header.AceFlags&windows.INHERIT_ONLY_ACE != 0 || ace.Header.AceType == windows.ACCESS_DENIED_ACE_TYPE {
			continue
		}
		if ace.Header.AceType != windows.ACCESS_ALLOWED_ACE_TYPE {
			return errors.New("目录包含未知授权规则")
		}
		// Write, add child, delete child, delete, owner and DAC changes.
		mask := uint32(0x500d0156)
		if parent {
			// Shared data drives often grant Modify on the containing folder.
			// Lock it against renames while staging. Reject DELETE_CHILD or DAC changes.
			mask = 0x100c0040
		}
		if (private || uint32(ace.Mask)&mask != 0) && !trusted((*windows.SID)(unsafe.Pointer(&ace.SidStart))) {
			return fmt.Errorf("目录允许非管理员写入或读取备份 %s，请选择受保护的程序目录", path)
		}
	}
	return nil
}

func createSafeDirectory(path string, private bool) error {
	if err := checkLocal(path); err != nil {
		return err
	}
	acl := "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
	if !private {
		acl += "(A;OICI;0x1200a9;;;BU)"
	}
	sd, err := windows.SecurityDescriptorFromString(acl)
	if err != nil {
		return err
	}
	p, err := windows.UTF16PtrFromString(path)
	if err != nil {
		return err
	}
	sa := windows.SecurityAttributes{SecurityDescriptor: sd}
	sa.Length = uint32(unsafe.Sizeof(sa))
	if err = windows.CreateDirectory(p, &sa); err != nil {
		return err
	}
	return protected(path, private)
}

func stateRoot(create bool) (string, error) {
	base, err := known(windows.FOLDERID_ProgramFilesX64)
	if err != nil {
		return "", err
	}
	dir := filepath.Join(base, product+" Recovery")
	if err = protected(base, false); err != nil {
		return "", err
	}
	if ok, err := exists(dir); err != nil {
		return "", err
	} else if !ok {
		if !create {
			return dir, nil
		}
		if err = createSafeDirectory(dir, true); err != nil {
			return "", err
		}
	}
	return dir, protected(dir, true)
}

func location(key string) (string, error) {
	k, err := registry.OpenKey(registry.LOCAL_MACHINE, key, registry.READ|registry.WOW64_64KEY)
	if errors.Is(err, registry.ErrNotExist) {
		return "", nil
	}
	if err != nil {
		return "", err
	}
	defer k.Close()
	dir, _, err := k.GetStringValue("InstallLocation")
	if errors.Is(err, registry.ErrNotExist) {
		if stat, e := k.Stat(); e == nil && stat.ValueCount == 0 {
			return "", nil
		}
	}
	if err != nil || dir == "" {
		return "", errors.New("安装记录不完整，请先修复现有版本")
	}
	return strings.TrimRight(dir, `\`), nil
}

func resolveTarget(preferred string) (string, bool, error) {
	msi, err := location(`SOFTWARE\RustDeskRev\InstallState\RustDeskRev`)
	if err != nil || msi != "" {
		return "", false, errors.New("已安装 MSI 版本，请使用 MSI 更新")
	}
	path, err := location(uninstall + product)
	if err != nil {
		return "", false, err
	}
	existing := path != ""
	if !existing {
		if preferred != "" {
			path = preferred
		} else {
			base, err := known(windows.FOLDERID_ProgramFilesX64)
			if err != nil {
				return "", false, err
			}
			path = filepath.Join(base, product)
		}
	} else {
		k, err := registry.OpenKey(registry.LOCAL_MACHINE, uninstall+product, registry.READ|registry.WOW64_64KEY)
		if err != nil {
			return "", false, err
		}
		defer k.Close()
		if n, _, e := k.GetIntegerValue("WindowsInstaller"); e == nil && n != 0 {
			return "", false, errors.New("请使用 MSI 更新")
		}
		installed, _, e := k.GetStringValue("RevProductVersion")
		if e == nil {
			if down, err := newer(installed, version); err != nil || down {
				return "", false, errors.New("拒绝降级，请使用对应安装包回滚")
			}
		} else if !errors.Is(e, registry.ErrNotExist) {
			return "", false, e
		}
	}
	if err := checkLocal(path); err != nil {
		return "", false, err
	}
	if err := verifyDirectory(filepath.Dir(path), false, true); err != nil {
		return "", false, err
	}
	if ok, err := exists(path); err != nil || ok != existing {
		return "", false, errors.New("安装目录与注册信息不符，停止以免覆盖数据")
	}
	if existing {
		exe := filepath.Join(path, executable)
		if err = checkLocal(exe); err != nil {
			return "", false, err
		}
		if ok, err := exists(exe); err != nil || !ok {
			return "", false, errors.New("已注册的安装目录缺少 RustDeskRev.exe")
		}
	}
	if src, err := os.Executable(); err != nil || inside(src, path) {
		return "", false, errors.New("请从安装目录外运行安装程序")
	}
	return path, existing, nil
}

func inside(p, root string) bool {
	return strings.HasPrefix(strings.ToLower(p)+`\`, strings.ToLower(root)+`\`)
}
