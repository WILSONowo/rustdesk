// Offline Setup unpacks only the archive bound at build time. No HTTP download,
// user-supplied install command, or executable from an existing install is used.
package main

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"embed"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"
)

const product = "RustDeskRev"
const executable = product + ".exe"

var version = "development"
var expectedSHA string

//go:embed embedded/*
var assets embed.FS

func newer(a, b string) (bool, error) {
	var v [2][3]uint64
	for i, raw := range []string{a, b} {
		parts := strings.Split(raw, ".")
		if len(parts) != 3 {
			return false, errors.New("invalid product version")
		}
		for j, s := range parts {
			n, err := strconv.ParseUint(s, 10, 16)
			if err != nil || strconv.FormatUint(n, 10) != s {
				return false, errors.New("invalid version component")
			}
			v[i][j] = n
		}
	}
	for j, n := range v[0] {
		if v[1][j] != n {
			return n > v[1][j], nil
		}
	}
	return false, nil
}

func bundle(dst string) error {
	b, err := assets.ReadFile("embedded/payload.zip")
	if err != nil {
		return errors.New("setup was built without a payload")
	}
	return extract(b, expectedSHA, dst)
}

// The packaging step verifies the individual hashes. The installer checks
// the digest of the full embedded archive and permits only these exact paths.
var displayFiles = map[string]bool{
	"usbmmidd_v2/License.txt":          true,
	"usbmmidd_v2/idd_instructions.txt": true,
	"usbmmidd_v2/usbmmIdd.inf":         true,
	"usbmmidd_v2/usbmmidd.cat":         true,
	"usbmmidd_v2/x64/usbmmIdd.dll":     true,
}

func extract(b []byte, expected, dst string) error {
	sum := sha256.Sum256(b)
	if hex.EncodeToString(sum[:]) != expected {
		return errors.New("installer payload checksum mismatch")
	}
	archive, err := zip.NewReader(bytes.NewReader(b), int64(len(b)))
	if err != nil {
		return err
	}
	if len(archive.File) > 2048 {
		return errors.New("unexpected archive size")
	}
	var root *os.Root
	if dst != "" {
		root, err = os.OpenRoot(dst)
		if err != nil {
			return err
		}
		defer root.Close()
	}
	total := uint64(0)
	seen := map[string]bool{}
	prefix := ""
	for _, entry := range archive.File {
		folder, name, ok := strings.Cut(entry.Name, "/")
		if prefix == "" {
			prefix = folder
		}
		if !ok || folder == "" || folder != prefix || !fs.ValidPath(folder) || folder == "." || !fs.ValidPath(name) || name == "." ||
			strings.ContainsAny(entry.Name, "\\:\"<>|?*%\r\n") || !filepath.IsLocal(filepath.FromSlash(name)) || !entry.Mode().IsRegular() {
			return errors.New("unsafe installer archive path")
		}
		for _, part := range strings.Split(name, "/") {
			if strings.HasSuffix(part, ".") || strings.HasSuffix(part, " ") {
				return errors.New("ambiguous filename")
			}
		}
		key := strings.ToLower(name)
		if seen[key] || !(displayFiles[name] || name == executable || name == "LICENCE" || strings.HasPrefix(name, "data/") ||
			(!strings.Contains(name, "/") && strings.HasSuffix(key, ".dll"))) {
			return errors.New("unexpected or duplicate installer file")
		}
		if entry.UncompressedSize64 > 256<<20 || total+entry.UncompressedSize64 > 512<<20 {
			return errors.New("installer expands beyond limit")
		}
		total += entry.UncompressedSize64
		if entry.UncompressedSize64 == 0 {
			return errors.New("empty installer file")
		}
		seen[key] = true
		if err := unpackFile(root, name, entry); err != nil {
			return err
		}
	}
	for name := range displayFiles {
		if !seen[strings.ToLower(name)] {
			return fmt.Errorf("missing virtual display driver file %s", name)
		}
	}
	for _, name := range []string{executable, "LICENCE", "librustdesk.dll", "flutter_windows.dll", "data/app.so", "data/icudtl.dat", "data/flutter_assets/AssetManifest.bin"} {
		if !seen[strings.ToLower(name)] {
			return fmt.Errorf("missing application resource %s", name)
		}
	}
	return nil
}

func unpackFile(root *os.Root, name string, entry *zip.File) error {
	src, err := entry.Open()
	if err != nil {
		return err
	}
	defer src.Close()
	var out io.Writer = io.Discard
	var f *os.File
	if root != nil {
		rel := filepath.FromSlash(name)
		if err := root.MkdirAll(filepath.Dir(rel), 0755); err != nil {
			return err
		}
		f, err = root.OpenFile(rel, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0755)
		if err != nil {
			return err
		}
		out = f
	}
	n, err := io.Copy(out, io.LimitReader(src, int64(entry.UncompressedSize64)+1))
	if f != nil {
		err = errors.Join(err, f.Sync(), f.Close())
	}
	if err != nil || n != int64(entry.UncompressedSize64) {
		return errors.New("unable to verify installer file")
	}
	return nil
}
