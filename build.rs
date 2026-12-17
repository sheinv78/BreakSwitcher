use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/breakswitcher.ico");
    println!("cargo:rerun-if-env-changed=RC");
    for source in [
        "assets/tray-ru.svg",
        "assets/tray-eng.svg",
        "assets/tray-paused.svg",
        "scripts/Build-TrayIcons.ps1",
    ] {
        println!("cargo:rerun-if-changed={source}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Лицензии входят в EXE и остаются с программой при копировании одного файла.
    for file in ["LICENSE", "THIRD_PARTY_NOTICES.txt"] {
        println!("cargo:rerun-if-changed={file}");
        fs::copy(file, out.join(file)).unwrap();
    }
    let icons = Command::new("pwsh")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-File",
            "scripts/Build-TrayIcons.ps1",
            "-OutputDirectory",
        ])
        .arg(&out)
        .status()
        .expect("Install PowerShell 7.2 or later");
    assert!(icons.success(), "Tray icon rendering failed");
    let version = env!("CARGO_PKG_VERSION");
    let numbers = version.replace('.', ",");
    fs::copy("assets/breakswitcher.ico", out.join("app.ico")).unwrap();
    let dialog = |id: u16, height: u16, footer: &str| {
        format!(
            r#"
{id} DIALOGEX 0, 0, 206, {height}
STYLE 0x80C800C0
CAPTION "BreakSwitcher {version}"
FONT 9, "Segoe UI", 400, 0, 1
BEGIN
    ICON 1, 106, 12, 14, 21, 21
    LTEXT "", 101, 42, 9, 155, 15
    LTEXT "", 102, 42, 26, 155, 16
    CONTROL "", -1, "STATIC", 0x50000010, 0, 46, 206, 1
    DEFPUSHBUTTON "Пауза", 103, 12, 56, 88, 21
    PUSHBUTTON "Выход", 104, 106, 56, 88, 21
{footer}
END
"#
        )
    };
    let compact = dialog(100, 88, "");
    let with_updates = dialog(
        110,
        130,
        r#"
    CONTROL "", -1, "STATIC", 0x50000010, 0, 87, 206, 1
    LTEXT "Автообновление включено", 109, 12, 95, 114, 12
    LTEXT "", 108, 12, 108, 114, 15
    PUSHBUTTON "Проверить", 107, 131, 97, 63, 21
"#,
    );
    fs::write(
        out.join("app.rc"),
        format!(
            r#"
#pragma code_page(65001)
1 ICON "app.ico"
2 ICON "tray-ru.ico"
3 ICON "tray-eng.ico"
4 ICON "tray-paused.ico"
5 ICON "tray-ru-paused.ico"
6 ICON "tray-eng-paused.ico"

{compact}
{with_updates}

LICENSE RCDATA "LICENSE"
THIRD_PARTY_NOTICES RCDATA "THIRD_PARTY_NOTICES.txt"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "BreakSwitcher\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "OriginalFilename", "BreakSwitcher.exe\0"
            VALUE "ProductName", "BreakSwitcher\0"
            VALUE "ProductVersion", "{version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
        ),
    )
    .unwrap();
    let rc = env::var_os("RC")
        .map(PathBuf::from)
        .or_else(|| {
            let base =
                PathBuf::from(env::var_os("ProgramFiles(x86)")?).join(r"Windows Kits\10\bin");
            fs::read_dir(base)
                .ok()?
                .flatten()
                .map(|d| d.path().join(r"x64\rc.exe"))
                .filter(|p| p.is_file())
                .max()
        })
        .unwrap_or_else(|| "rc.exe".into());
    let status = Command::new(rc)
        .current_dir(&out)
        .args(["/nologo", "/fo", "app.res", "app.rc"])
        .status()
        .expect("Install Windows SDK");
    assert!(status.success(), "Resource compilation failed");
    println!("cargo:rustc-link-arg={}", out.join("app.res").display());
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
    );
}
