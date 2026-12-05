//! What the native GPU project writer shares: copying the template, filling its placeholders, the SDK path.

use orbital_core_base::shell::ShellError;
use std::path::Path;

/// Write `local.properties` with `sdk.dir` from `ANDROID_HOME`, falling back
/// to `ANDROID_SDK_ROOT`; skipped silently when neither is set.
pub(crate) fn write_local_properties(target_dir: &Path) -> Result<(), ShellError> {
    let sdk_dir = match std::env::var("ANDROID_HOME").or_else(|_| std::env::var("ANDROID_SDK_ROOT"))
    {
        Ok(dir) => dir,
        Err(_) => return Ok(()),
    };
    std::fs::write(
        target_dir.join("local.properties"),
        format!("sdk.dir={}\n", sdk_dir),
    )?;
    Ok(())
}

pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), ShellError> {
    if !dst.exists() {
        std::fs::create_dir_all(dst)?;
    }

    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let file_name = entry.file_name();
        let file_name_str = file_name.to_string_lossy();

        if file_name_str == "generated"
            || file_name_str == "build"
            || file_name_str == ".gradle"
            || file_name_str == ".git"
            || file_name_str == "local.properties"
        {
            continue;
        }

        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }

    Ok(())
}

pub(crate) fn replace_placeholders_in_dir(
    dir: &Path,
    replacements: &std::collections::HashMap<&str, String>,
) -> Result<(), ShellError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            replace_placeholders_in_dir(&path, replacements)?;
            continue;
        }

        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let is_text = matches!(
            ext,
            "kt" | "kts" | "java" | "xml" | "properties" | "md" | "txt" | "gradle"
        );
        if !is_text {
            continue;
        }

        let content = std::fs::read_to_string(&path)?;
        let mut updated = content;
        for (placeholder, value) in replacements {
            updated = updated.replace(placeholder, value);
        }
        std::fs::write(&path, updated)?;
    }
    Ok(())
}

pub(crate) fn to_package_name(s: &str) -> String {
    s.to_lowercase()
        .replace(['-', ' '], "_")
        .replace(|c: char| !c.is_alphanumeric() && c != '_', "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_to_package_name() {
        assert_eq!(to_package_name("My-App"), "my_app");
        assert_eq!(to_package_name("hello world"), "hello_world");
    }

    // `ANDROID_HOME` / `ANDROID_SDK_ROOT` / `ORBITAL_NATIVE_LIB_DIR` are
    // process-global; this lock serializes the tests below so they don't
    // stomp each other when the test harness runs them on parallel threads.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "orbital_android_shell_test_{label}_{}_{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn local_properties_written_from_android_home() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var("ANDROID_HOME").ok();
        let prev_sdk = std::env::var("ANDROID_SDK_ROOT").ok();
        std::env::remove_var("ANDROID_SDK_ROOT");
        std::env::set_var("ANDROID_HOME", "/fake/sdk/path");

        let target = unique_temp_dir("local_properties");
        std::fs::create_dir_all(&target).unwrap();
        let result = write_local_properties(&target);

        match prev_home {
            Some(v) => std::env::set_var("ANDROID_HOME", v),
            None => std::env::remove_var("ANDROID_HOME"),
        }
        match prev_sdk {
            Some(v) => std::env::set_var("ANDROID_SDK_ROOT", v),
            None => std::env::remove_var("ANDROID_SDK_ROOT"),
        }

        result.expect("write_local_properties should succeed when ANDROID_HOME is set");
        let contents = std::fs::read_to_string(target.join("local.properties")).unwrap();
        assert_eq!(contents, "sdk.dir=/fake/sdk/path\n");
        std::fs::remove_dir_all(&target).ok();
    }

    #[test]
    fn local_properties_skipped_when_no_sdk_env() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var("ANDROID_HOME").ok();
        let prev_sdk = std::env::var("ANDROID_SDK_ROOT").ok();
        std::env::remove_var("ANDROID_HOME");
        std::env::remove_var("ANDROID_SDK_ROOT");

        let target = unique_temp_dir("local_properties_skip");
        std::fs::create_dir_all(&target).unwrap();
        let result = write_local_properties(&target);

        if let Some(v) = prev_home {
            std::env::set_var("ANDROID_HOME", v);
        }
        if let Some(v) = prev_sdk {
            std::env::set_var("ANDROID_SDK_ROOT", v);
        }

        result.expect("write_local_properties should not error when neither var is set");
        assert!(!target.join("local.properties").exists());
        std::fs::remove_dir_all(&target).ok();
    }
}
