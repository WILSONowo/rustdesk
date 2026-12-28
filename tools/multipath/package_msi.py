#!/usr/bin/env python3
"""Build the isolated x64 RustDeskRev MSI from a clean native release directory.

Example (Debian 12 with wixl and msitools):
    python3 tools/multipath/package_msi.py release/RustDeskRev dist --recovery resume.exe
"""
import argparse
import hashlib
import re
import shutil
import subprocess
import tempfile
import uuid
import xml.etree.ElementTree as ET
from pathlib import Path
from release_payload import validate, windows_build_date

APP = "RustDeskRev"
VERSION = (Path(__file__).resolve().parents[2] / "PRODUCT_VERSION").read_text().strip()


def servicing_version(version):
    # MSI compares only three fields. Reserve the 1.x range for MP previews.
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Invalid RustDeskRev version")
    major, minor, patch = map(int, version.split("."))
    if not (1 <= major <= 254 and minor <= 255 and patch <= 65535):
        raise ValueError("Version cannot be represented by Windows Installer")
    return f"{major+1}.{minor}.{patch}"

EXE = APP + ".exe"
UPGRADE = uuid.uuid5(uuid.NAMESPACE_DNS, "windows.x64.rev.rustdesk.nekoarc.top")


def guid(name):
    return str(uuid.uuid5(UPGRADE, name)).upper()


def identifier(kind, name):
    return kind + hashlib.sha256(name.lower().encode()).hexdigest()[:24]


# Type 2 EXE from Binary; deferred, non-impersonating. Rollback actions are
# scheduled in reverse execution order. No installer property becomes a command.
ACTIONS = [
    ("RevRestore", 3330, "restore", 1510),
    ("RevPrepare", 3074, "prepare", 1520),
    ("RevQuiesce", 3330, "quiesce", 5940),
    ("RevVerify", 3074, "verify", 5950),
    ("RevCommit", 3586, "commit", 5960),
]

def build_tree(files, version, build_date):
    add = ET.SubElement
    root = ET.Element("Wix", xmlns="http://schemas.microsoft.com/wix/2006/wi")
    product = add(root, "Product", Id=guid("product/" + version), Name=f"{APP} {VERSION}",
                  Language="1033", Version=version, Manufacturer=APP,
                  UpgradeCode=str(UPGRADE).upper())
    add(product, "Package", InstallerVersion="500", Compressed="yes", InstallScope="perMachine")
    add(product, "Media", Id="1", Cabinet="rev.cab", EmbedCab="yes")
    # All payloads belong exclusively to Rev. Re-copy equal-version files
    # too: a major upgrade may remove them after MSI has costed the package.
    add(product, "Property", Id="REINSTALLMODE", Value="amus")
    add(product, "MajorUpgrade", DowngradeErrorMessage="A newer version of RustDeskRev is installed.")
    add(product, "Binary", Id="RevHealth", SourceFile="resume.exe")
    target = add(product, "Directory", Id="TARGETDIR", Name="SourceDir")
    program = add(target, "Directory", Id="ProgramFiles64Folder")
    install = add(program, "Directory", Id="INSTALLDIR", Name=APP)
    add(target, "Directory", Id="ProgramMenuFolder")
    feature = add(product, "Feature", Id="Main", Title=APP, Level="1")
    dirs = {".": install}

    def component(parent, name):
        key = identifier("C", name)
        comp = add(parent, "Component", Id=key, Guid=guid("component/" + name.lower()), Win64="yes")
        add(feature, "ComponentRef", Id=key)
        return comp

    for rel in files:
        parent = install
        for path in reversed(rel.parents):
            key = path.as_posix()
            if key not in dirs:
                dirs[key] = add(parent, "Directory", Id=identifier("D", key), Name=path.name)
            parent = dirs[key]
        name = rel.as_posix()
        comp = component(parent, name)
        fid = "MainExe" if name == EXE else identifier("F", name)
        add(comp, "File", Id=fid, Name=rel.name, Source="payload/" + name, KeyPath="yes")
        if name == EXE:
            add(comp, "Shortcut", Id="LaunchRev", Name=APP, Directory="ProgramMenuFolder",
                Target="[#MainExe]", WorkingDirectory="INSTALLDIR")
            add(comp, "ServiceInstall", Id="InstallRev", Name=APP, DisplayName=APP + " Service",
                Type="ownProcess", Start="demand", ErrorControl="normal", Arguments="--service")
            add(comp, "ServiceControl", Id="ControlRev", Name=APP,
                Stop="both", Remove="uninstall", Wait="yes")

    # The regular client's upgrade code, protocol, Start menu and service stay untouched.
    comp = component(install, "install-state")
    state = r"Software\RustDeskRev\InstallState\RustDeskRev"
    for key, value in [
        ("InstallLocation", "[INSTALLDIR]"),
        ("WindowsInstaller", "1"),
        ("MsiProductCode", "[ProductCode]"),
        ("UninstallString", "msiexec.exe /x [ProductCode]"),
        ("DisplayVersion", VERSION),
        ("RevProductVersion", VERSION),
        ("BuildDate", build_date),
    ]:
        add(comp, "RegistryValue", Root="HKLM", Key=state, Name=key, Value=value,
            Type="integer" if key == "WindowsInstaller" else "string",
            KeyPath="yes" if key == "MsiProductCode" else "no")
    proto = r"Software\Classes\rustdeskrev"
    add(comp, "RegistryValue", Root="HKLM", Key=proto, Type="string", Value="URL:RustDeskRev")
    add(comp, "RegistryValue", Root="HKLM", Key=proto, Type="string", Name="URL Protocol", Value="")
    add(comp, "RegistryValue", Root="HKLM", Key=proto + r"\shell\open\command",
        Type="string", Value='"[#MainExe]" "%1"')
    return ET.ElementTree(root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("dist", type=Path)
    parser.add_argument("--recovery", type=Path, required=True)
    args = parser.parse_args()
    validate(args.release, "windows")
    release = args.release.resolve(strict=True)
    build_date = windows_build_date(release)
    dest = args.dist.resolve()
    payload = sorted(release.rglob("*"))
    if any(p.is_symlink() for p in payload):
        parser.error("release directory must not contain links")
    files = [p.relative_to(release) for p in payload if p.is_file()]
    if not {Path(EXE), Path("librustdesk.dll"), Path("data/app.so"), Path("LICENCE")} <= set(files):
        parser.error("release missing required files")
    if any(p.suffix.lower() in {".exe", ".pdb", ".key", ".pfx", ".log"} and p != Path(EXE)
           for p in files) or len({str(p).casefold() for p in files}) != len(files):
        parser.error("unexpected release contents or duplicate names")
    dest.mkdir(parents=True, exist_ok=True)
    dest = dest / f"rustdeskrev-{VERSION}-x86_64.msi"
    if dest.exists():
        parser.error("Choose a clean output directory")
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        shutil.copytree(release, cwd / "payload")
        shutil.copyfile(args.recovery, cwd / "resume.exe")
        build_tree(files, servicing_version(VERSION), build_date).write(cwd / "rev.wxs", encoding="utf-8", xml_declaration=True)
        subprocess.run(["wixl", "-a", "x64", "-o", "rev.msi", "rev.wxs"], cwd=cwd, check=True)
        output = cwd / "rev.msi"
        # Complete the new transaction before removing the prior product.
        # Stable component GUIDs and late removal keep the old package rollbackable.
        def sql(statement):
            subprocess.run(["msibuild", "rev.msi", "-q", statement], cwd=cwd, check=True)
        sql("UPDATE `InstallExecuteSequence` SET `Sequence`=6500 WHERE `Action`='RemoveExistingProducts'")
        sql("INSERT INTO `InstallExecuteSequence` (`Action`, `Sequence`) VALUES ('InstallExecute', 6400)")
        if "CustomAction" not in subprocess.check_output(["msiinfo", "tables", output],text=True).splitlines():
            sql("CREATE TABLE `CustomAction` (`Action` CHAR(72) NOT NULL, `Type` SHORT NOT NULL, `Source` CHAR(72), `Target` CHAR(255) PRIMARY KEY `Action`)")
        for action, kind, arg, when in ACTIONS:
            sql(f"INSERT INTO `CustomAction` (`Action`, `Type`, `Source`, `Target`) VALUES ('{action}', {kind}, 'RevHealth', '{arg}')")
            sql(f"INSERT INTO `InstallExecuteSequence` (`Action`, `Condition`, `Sequence`) VALUES ('{action}', 'NOT REMOVE AND NOT UPGRADINGPRODUCTCODE', {when})")
        tables = set(subprocess.check_output(["msiinfo", "tables", output], text=True).splitlines())
        required = {"ServiceInstall", "ServiceControl", "Registry", "Shortcut", "Upgrade", "File"}

        def rows(table):
            raw = subprocess.check_output(["msiinfo", "export", output, table], text=True)
            return [line.split("\t") for line in raw.splitlines()[3:]]

        actions = sorted(tuple(row[:4]) for row in rows("CustomAction"))
        expected = sorted((a, str(t), "RevHealth", v) for a, t, v, _ in ACTIONS)
        seq = {row[0]: row[1:] for row in rows("InstallExecuteSequence")}
        if any(seq[a] != ["NOT REMOVE AND NOT UPGRADINGPRODUCTCODE", str(n)] for a, _, _, n in ACTIONS):
            raise RuntimeError("Incorrect update action sequence")
        if seq["InstallExecute"][-1] != "6400" or seq["RemoveExistingProducts"][-1] != "6500":
            raise RuntimeError("Unprotected major upgrade")
        if subprocess.check_output(["msiinfo","extract",output,"Binary.RevHealth"]) != args.recovery.read_bytes():
            raise RuntimeError("Recovery action mismatch")
        if (required - tables) or actions != expected:
            raise RuntimeError(f"unexpected MSI tables: {sorted(tables)}")
        if dict(rows("Property")).get("REINSTALLMODE") != "amus":
            raise RuntimeError("Expected full payload replacement")
        state = {r[3]: r[4] for r in rows("Registry") if r[2] == r"Software\RustDeskRev\InstallState\RustDeskRev"}
        if (state.get("BuildDate"), state.get("RevProductVersion"), state.get("DisplayVersion")) != (build_date, VERSION, VERSION):
            raise RuntimeError("Incorrect MSI application version or build date")
        service, = rows("ServiceInstall")
        control, = rows("ServiceControl")
        if (service[1] != APP or service[3:5] != ["16", "3"] or service[10] != "--service"
                or control[1:3] != [APP, "162"] or control[-1] != service[11]):
            raise RuntimeError("Unexpected service registration")
        if any(int(row[3]) & 256 == 0 for row in rows("Component")):
            raise RuntimeError("Expected 64-bit installer components")
        if any(row[1] != "2" or row[2] not in (r"Software\RustDeskRev\InstallState\RustDeskRev",
                                               r"Software\Classes\rustdeskrev",
                                               r"Software\Classes\rustdeskrev\shell\open\command")
               for row in rows("Registry")):
            raise RuntimeError("Unexpected registry entry")
        folder = cwd / "extract"
        folder.mkdir()
        subprocess.run(["msiextract", "-C", folder, output], check=True, stdout=subprocess.DEVNULL)
        exe, = folder.rglob(EXE)
        paths = [p for p in folder.rglob("*") if p.is_file()]
        if len(paths) != len(files) or any((exe.parent / p).read_bytes() != (release / p).read_bytes()
                                           for p in files):
            raise RuntimeError("MSI payload mismatch")
        shutil.copyfile(output, dest)
        print(f"Verified {len(files)} files in {dest.name}")


if __name__ == "__main__":
    main()
