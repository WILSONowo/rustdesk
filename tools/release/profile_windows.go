//go:build migration

package main

import (
	"errors"
	"path/filepath"

	"golang.org/x/sys/windows"
)

type profileLocation struct {
	src, dst, kind string
	required       bool
}

func locationFor(root, kind string, required bool) profileLocation {
	return profileLocation{filepath.Join(root, legacy, "config"), filepath.Join(root, product, "config"), kind, required}
}

func migrationLocations(j *Journal) ([]profileLocation, error) {
	roaming, err := known(windows.FOLDERID_RoamingAppData)
	if err != nil {
		return nil, err
	}
	paths := []profileLocation{locationFor(roaming, "user", !j.Legacy.Installed)}
	if !j.Legacy.Installed {
		return paths, nil
	}
	win, err := windows.GetWindowsDirectory()
	if err != nil {
		return nil, err
	}
	machine, err := machineLocation(win)
	if err != nil {
		return nil, err
	}
	return append(paths, machine), nil
}

func machineLocation(win string) (profileLocation, error) {
	service := locationFor(filepath.Join(win, `ServiceProfiles\LocalService\AppData\Roaming`), "service", true)
	other := locationFor(filepath.Join(win, `System32\config\systemprofile\AppData\Roaming`), "service", true)
	for _, dir := range []string{service.src, service.dst, other.src, other.dst} {
		if err := checkLocal(dir); err != nil {
			return profileLocation{}, err
		}
	}
	first, err := exists(filepath.Join(service.src, legacy+".toml"))
	if err != nil {
		return profileLocation{}, err
	}
	second, err := exists(filepath.Join(other.src, legacy+".toml"))
	if err != nil {
		return profileLocation{}, err
	}
	if first && second {
		return profileLocation{}, errors.New("发现两套系统服务身份，需核实当前生效目录")
	}
	if !first && !second {
		return profileLocation{}, errors.New("无法确认原服务身份，停止以避免新建设备")
	}
	if second {
		service, other = other, service
	}
	// Check this again after startup. Do not accept readiness from the
	// alternate Windows profile (for example, a previous test installation).
	for _, suffix := range []string{".toml", "2.toml"} {
		found, err := exists(filepath.Join(other.dst, product+suffix))
		if err != nil {
			return profileLocation{}, err
		}
		if found {
			return profileLocation{}, errors.New("新版服务身份目录与原版不一致，需核实系统服务配置")
		}
	}
	return service, nil
}

func verifyLegacy(dir string, j *Journal) error {
	profiles, err := migrationLocations(j)
	if err != nil {
		return err
	}
	for _, p := range profiles {
		if p.required {
			return verifyImported(filepath.Join(dir, j.ID, p.kind+"-"+legacy), p.dst)
		}
	}
	return errors.New("未找到要校验的设备身份")
}
