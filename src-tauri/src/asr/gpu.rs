#[cfg(target_os = "windows")]
use std::path::Path;
use std::process::Command;

pub(crate) fn configure_bg_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

pub fn detect_gpu_capabilities() -> crate::models::GpuCapabilities {
    if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
        return crate::models::GpuCapabilities {
            has_cuda: false,
            has_metal: true,
            gpu_name: "Apple Silicon (Metal)".to_string(),
            recommended_backend: "metal".to_string(),
        };
    }

    let mut smi_cmd = Command::new("nvidia-smi");
    configure_bg_command(&mut smi_cmd);
    if let Ok(out) = smi_cmd
        .args(["--query-gpu=name", "--format=csv,noheader"])
        .output()
    {
        if out.status.success() {
            let name = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if !name.is_empty() {
                return crate::models::GpuCapabilities {
                    has_cuda: true,
                    has_metal: false,
                    gpu_name: name,
                    recommended_backend: "cuda".to_string(),
                };
            }
        }
    }

    #[cfg(target_os = "windows")]
    if Path::new(r"C:\Windows\System32\nvcuda.dll").exists() {
        return crate::models::GpuCapabilities {
            has_cuda: true,
            has_metal: false,
            gpu_name: "NVIDIA GPU (CUDA)".to_string(),
            recommended_backend: "cuda".to_string(),
        };
    }

    crate::models::GpuCapabilities {
        has_cuda: false,
        has_metal: false,
        gpu_name: "CPU (OpenBLAS)".to_string(),
        recommended_backend: "cpu".to_string(),
    }
}