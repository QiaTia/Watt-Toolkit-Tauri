//! Windows 资源嵌入：应用图标 + 版本信息。
//!
//! 注意：gpui 0.3 默认启用 `windows-manifest` feature，已经向可执行文件嵌入了
//! RT_MANIFEST（ID 1，asInvoker + DPI awareness）；本 build.rs 不能再嵌入第二份
//! manifest，否则 MSVC 链接器报 CVT1100 资源重复。
//! 打包阶段由 `scripts/packaging/patch-manifest.py` 用合并后的
//! `scripts/packaging/app.manifest`（保留 gpui 的 DPI/Heap 设置 + requireAdministrator）
//! 替换这一份 RT_MANIFEST，保证 Hosts 模式可写系统 hosts。
//!
//! 图标复用 `src-tauri/icons/icon.ico`，与 Tauri 版外观一致。

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../src-tauri/icons/icon.ico");

    if !cfg!(target_os = "windows") {
        return;
    }

    let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon = root
        .join("../src-tauri/icons/icon.ico")
        .canonicalize()
        .expect("找不到 icon.ico");
    // rc.exe 会把路径中的 `\a` 等当作转义序列，且不接受 `\\?\` 扩展路径前缀：
    // 去掉前缀后把每个反斜杠翻倍，确保资源编译器还原出原始路径。
    let rc_path = |p: std::path::PathBuf| -> String {
        let s = p.to_string_lossy().into_owned();
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        s.replace('\\', "\\\\")
    };
    let icon = rc_path(icon);

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let mut nums: Vec<u16> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u16>().unwrap_or(0))
        .collect();
    while nums.len() < 4 {
        nums.push(0);
    }
    let (major, minor, patch, build) = (nums[0], nums[1], nums[2], nums[3]);

    // rc.exe 按本地 ANSI 代码页读取，故 .rc 与 manifest 均保持 ASCII-only
    let rc = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},{build}
PRODUCTVERSION {major},{minor},{patch},{build}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Watt Toolkit"
      VALUE "FileDescription", "Watt Toolkit"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "watt-toolkit-gpui"
      VALUE "LegalCopyright", "GPL-3.0"
      VALUE "OriginalFilename", "Watt Toolkit.exe"
      VALUE "ProductName", "Watt Toolkit"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR 未设置"))
        .join("resources.rc");
    std::fs::write(&out, rc).expect("写入 resources.rc 失败");

    embed_resource::compile(&out, embed_resource::NONE)
        .manifest_optional()
        .expect("嵌入 Windows 资源失败");
}
