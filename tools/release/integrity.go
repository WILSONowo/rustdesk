package main

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
)

// Check every directory entry (including unexpected DLLs) before restoring a
// service from a previous install. The reference digest lives in the protected
// journal, never alongside the saved tree. Do not follow reparse points.
func treeStamp(dir string) (string, error) {
	if err := checkLocal(dir); err != nil {
		return "", err
	}
	info, err := os.Lstat(dir)
	if err != nil {
		return "", err
	}
	hash := sha256.New()
	var total int64
	var count int
	record := func(rel string, f *os.File) error {
		st, e := f.Stat()
		if e != nil || !st.Mode().IsRegular() || !singleFile(f) {
			return errors.New("不支持链接或特殊文件")
		}
		total += st.Size()
		if total > 2<<30 {
			return errors.New("恢复目录超出大小限制")
		}
		digest := sha256.New()
		n, e := io.Copy(digest, io.LimitReader(f, st.Size()+1))
		if e != nil || n != st.Size() {
			return errors.New("校验时文件发生变动")
		}
		fmt.Fprintf(hash, "f%q:%x\n", rel, digest.Sum(nil))
		return nil
	}
	if info.IsDir() {
		root, err := os.OpenRoot(dir)
		if err != nil {
			return "", err
		}
		defer root.Close()
		err = fs.WalkDir(root.FS(), ".", func(rel string, d fs.DirEntry, e error) error {
			if e != nil || rel == "." {
				return e
			}
			count++
			if count > 50000 || !filepath.IsLocal(filepath.FromSlash(rel)) ||
				checkLocal(filepath.Join(dir, rel)) != nil || d.Type()&fs.ModeSymlink != 0 {
				return errors.New("无效的备份目录项")
			}
			if d.IsDir() {
				fmt.Fprintf(hash, "d%q\n", rel)
				return nil
			}
			if !d.Type().IsRegular() {
				return errors.New("备份中存在特殊文件")
			}
			f, e := root.Open(rel)
			if e != nil {
				return e
			}
			defer f.Close()
			return record(rel, f)
		})
		if err != nil {
			return "", err
		}
	} else {
		if !info.Mode().IsRegular() {
			return "", errors.New("备份文件无效")
		}
		f, err := os.Open(dir)
		if err != nil {
			return "", err
		}
		defer f.Close()
		if err = record(".", f); err != nil {
			return "", err
		}
	}
	return hex.EncodeToString(hash.Sum(nil)), nil
}

func verifyStamp(dir, expected string) error {
	got, e := treeStamp(dir)
	if e != nil || got != expected {
		return errors.New("原程序或备份已变动，已停止自动恢复，请保留所有恢复文件")
	}
	return nil
}

func (c Change) canRestore() error {
	if c.Installed != "" {
		// Do not displace a newly-created user link or a changed destination.
		saved, err := exists(c.Saved)
		if err != nil {
			return err
		}
		staged, err := exists(c.Staged)
		if err != nil {
			return err
		}
		// An untouched stage proves that this install did not create the
		// destination. A concurrent user file must not block program rollback.
		if !c.HadOriginal && staged {
			return nil
		}
		if live, err := exists(c.Live); err != nil {
			return err
		} else if live && (saved || !c.HadOriginal) {
			if c.Remove || staged || verifyStamp(c.Live, c.Installed) != nil {
				return errors.New("shortcut changed since installation")
			}
		}
	}
	if !c.HadOriginal {
		return nil
	}
	if saved, e := exists(c.Saved); e != nil {
		return e
	} else if saved {
		return verifyStamp(c.Saved, c.Prior)
	}
	// If the forward rename never happened (or this is an interrupted
	// rollback), the original must still be in place.
	return verifyStamp(c.Live, c.Prior)
}

func (j *Journal) validateRestore() error {
	for _, c := range j.Changes {
		if err := c.canRestore(); err != nil {
			return err
		}
	}
	if j.Original != "" {
		return verifyStamp(j.Original, j.LegacyStamp)
	}
	return nil
}
