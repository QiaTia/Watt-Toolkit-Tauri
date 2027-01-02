#!/usr/bin/env python3
"""把合并后的应用清单替换进已编译的 GPUI exe（RT_MANIFEST / ID 1）。

gpui 0.3 默认通过 `windows-manifest` feature 嵌入 asInvoker + DPI awareness 的
RT_MANIFEST；Cargo 无法关闭传递依赖的 default feature，而链接两份 manifest 会
触发 CVT1100。因此在打包阶段用 Win32 UpdateResourceW 原子替换这一份资源：
保留 gpui 的 DPI/Heap 设置，同时把请求权限提升为 requireAdministrator。

用法：
  python scripts/packaging/patch-manifest.py <exe_path> [manifest_path]

替换后可用 `mt.exe -inputresource:<exe>;#1 -out:` 或 PowerShell
`Get-Content` 等方式校验清单内容。
"""

import ctypes
import sys
from ctypes import wintypes
from pathlib import Path

# Windows runner 控制台默认 cp1252，中文输出会 UnicodeEncodeError（补丁已写完仍判失败）
if sys.stdout.encoding and sys.stdout.encoding.lower() not in ("utf-8", "utf8"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")

RT_MANIFEST = 24
LANG_EN_US = 0x0409


def make_int_resource(value: int) -> wintypes.LPCWSTR:
    return ctypes.cast(value, wintypes.LPCWSTR)


def patch(exe: Path, manifest: Path) -> None:
    if not exe.is_file():
        raise FileNotFoundError(f"找不到可执行文件: {exe}")
    if not manifest.is_file():
        raise FileNotFoundError(f"找不到应用清单: {manifest}")

    data = manifest.read_bytes()
    # Win32 UpdateResourceW 要求资源数据可写且生命周期覆盖调用
    buf = ctypes.create_string_buffer(data, len(data))

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.BeginUpdateResourceW.argtypes = [wintypes.LPCWSTR, wintypes.BOOL]
    kernel32.BeginUpdateResourceW.restype = wintypes.HANDLE
    kernel32.UpdateResourceW.argtypes = [
        wintypes.HANDLE,
        wintypes.LPCWSTR,
        wintypes.LPCWSTR,
        wintypes.WORD,
        ctypes.c_void_p,
        wintypes.DWORD,
    ]
    kernel32.UpdateResourceW.restype = wintypes.BOOL
    kernel32.EndUpdateResourceW.argtypes = [wintypes.HANDLE, wintypes.BOOL]
    kernel32.EndUpdateResourceW.restype = wintypes.BOOL

    handle = kernel32.BeginUpdateResourceW(str(exe.resolve()), False)
    if not handle:
        raise OSError(ctypes.get_last_error(), "BeginUpdateResourceW 失败")

    ok = kernel32.UpdateResourceW(
        handle,
        make_int_resource(RT_MANIFEST),
        make_int_resource(1),
        LANG_EN_US,
        ctypes.cast(buf, ctypes.c_void_p),
        len(data),
    )
    if not ok:
        err = ctypes.get_last_error()
        kernel32.EndUpdateResourceW(handle, True)
        raise OSError(err, "UpdateResourceW 失败")

    if not kernel32.EndUpdateResourceW(handle, False):
        raise OSError(ctypes.get_last_error(), "EndUpdateResourceW 失败")
    print(f"已替换 RT_MANIFEST: {exe}")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        print("usage: patch-manifest.py <exe_path> [manifest_path]", file=sys.stderr)
        sys.exit(2)
    target = Path(sys.argv[1])
    manifest_path = (
        Path(sys.argv[2])
        if len(sys.argv) > 2
        else Path(__file__).resolve().parent / "app.manifest"
    )
    patch(target, manifest_path)
