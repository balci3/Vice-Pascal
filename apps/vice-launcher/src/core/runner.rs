use anyhow::{Context, Result, bail};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;

use super::config::{LauncherPaths, LauncherSettings};
use super::hardware::GpuInfo;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub enum RunnerEvent {
    GameExited(Option<i32>),
    PrecompileLine(String),
    PrecompileDone(Result<String, String>),
    NvProfileDone(Result<String, String>),
}

pub fn launch_game(
    settings: &LauncherSettings,
    paths: &LauncherPaths,
    tx: Sender<RunnerEvent>,
) -> Result<()> {
    if !settings.is_game_dir_valid() {
        bail!("Oyun klasörü geçersiz: game_scarlett_master.exe bulunamadı.");
    }

    let engine_exe = paths.engine_exe_path(settings.engine_binary);
    if !engine_exe.exists() {
        bail!(
            "Başlatıcı motoru bulunamadı: {}",
            engine_exe.display()
        );
    }

    fs::create_dir_all(&paths.cache_dir)?;
    fs::create_dir_all(&paths.data_dir)?;
    fs::create_dir_all(&paths.logs_dir)?;

    let log_path = paths.play_log_path();
    let log_stdout = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
        .with_context(|| format!("Log dosyası açılamadı: {}", log_path.display()))?;
    let log_stderr = log_stdout.try_clone()?;

    let game_exe = Path::new(settings.game_dir.trim()).join("game_scarlett_master.exe");
    let budget_str = if settings.safe_mode {
        "2000".to_string()
    } else {
        settings.stream_budget.to_string()
    };

    let mut cmd = Command::new(&engine_exe);
    cmd.current_dir(&paths.root_dir)
        .args([
            "run",
            &game_exe.to_string_lossy(),
            "--execute",
            "--console",
            "series-s",
            "--stream-budget",
            &budget_str,
            "--",
            "-skipToIIS",
        ])
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_stderr))
        .creation_flags(CREATE_NO_WINDOW);

    for (k, v) in settings.build_runtime_env(paths) {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Oyun başlatılamadı: {}", engine_exe.display()))?;

    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code());
        let _ = tx.send(RunnerEvent::GameExited(code));
    });

    Ok(())
}

pub fn run_precompile(
    settings: &LauncherSettings,
    paths: &LauncherPaths,
    tx: Sender<RunnerEvent>,
) -> Result<()> {
    if !settings.is_game_dir_valid() {
        bail!("Önce geçerli oyun klasörünü seçmelisiniz.");
    }

    let engine_exe = paths.engine_exe_path(settings.engine_binary);
    if !engine_exe.exists() {
        bail!("Motor dosyası bulunamadı: {}", engine_exe.display());
    }

    fs::create_dir_all(&paths.cache_dir)?;
    fs::create_dir_all(&paths.data_dir)?;

    let game_exe = Path::new(settings.game_dir.trim()).join("game_scarlett_master.exe");
    let jobs = std::thread::available_parallelism()
        .map(|n| n.get().clamp(4, 12))
        .unwrap_or(8);

    let mut cmd = Command::new(&engine_exe);
    cmd.current_dir(&paths.root_dir)
        .args([
            "precompile",
            &game_exe.to_string_lossy(),
            "--jobs",
            &jobs.to_string(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    for (k, v) in LauncherSettings::precompile_env(paths) {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().context("Precompile süreci başlatılamadı")?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    std::thread::spawn(move || {
        if let Some(out) = stdout {
            let tx_out = tx.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = tx_out.send(RunnerEvent::PrecompileLine(line));
                }
            });
        }
        if let Some(err) = stderr {
            let tx_err = tx.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = tx_err.send(RunnerEvent::PrecompileLine(line));
                }
            });
        }

        let res = match child.wait() {
            Ok(status) if status.success() => {
                Ok("Shader önbelleği (Precompile) başarıyla tamamlandı.".to_string())
            }
            Ok(status) => Err(format!(
                "Precompile hata kodu ile sonlandı: {:?}",
                status.code()
            )),
            Err(e) => Err(format!("Precompile bekleme hatası: {e}")),
        };
        let _ = tx.send(RunnerEvent::PrecompileDone(res));
    });

    Ok(())
}

pub fn run_nv_profile_uac(engine_exe: &Path, tx: Sender<RunnerEvent>) -> Result<()> {
    if !engine_exe.exists() {
        bail!("Motor dosyası bulunamadı: {}", engine_exe.display());
    }
    let exe_str = engine_exe.to_string_lossy().into_owned();

    std::thread::spawn(move || {
        let res = execute_elevated_nv_profile(&exe_str).map_err(|e| format!("{e:#}"));
        let _ = tx.send(RunnerEvent::NvProfileDone(res));
    });

    Ok(())
}

fn execute_elevated_nv_profile(exe_path: &str) -> Result<String> {
    let escaped = exe_path.replace('\'', "''");
    let script = format!(
        "$p = Start-Process -FilePath '{escaped}' -ArgumentList 'nv-profile','--mb','2048' -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
    );

    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("Yönetici izni (UAC) isteği başlatılamadı")?;

    let signed_code = status.code().unwrap_or(-1);
    if signed_code == 0 {
        Ok("NVIDIA Shader Heap (2048 MiB) başarıyla ayarlandı.".to_string())
    } else if signed_code == -137 {
        bail!(
            "Hata -137: Yönetici izni eksik veya NVIDIA sürücü profili kilitli. Sürücüyü güncelleyip yönetici olarak tekrar deneyin."
        );
    } else {
        bail!("nv-profile çıkış kodu: {signed_code}");
    }
}

pub fn read_play_log_tail(paths: &LauncherPaths, max_lines: usize) -> Vec<String> {
    let path = paths.play_log_path();
    let Ok(content) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    if lines.len() > max_lines {
        lines[lines.len() - max_lines..].to_vec()
    } else {
        lines
    }
}

pub fn build_discord_summary(
    gpu: &GpuInfo,
    local_version: Option<&str>,
    settings: &LauncherSettings,
    log_lines: &[String],
) -> String {
    let hitch_count = log_lines
        .iter()
        .filter(|l| l.contains("HITCH") || l.contains("STALL"))
        .count();
    let error_lines: Vec<&str> = log_lines
        .iter()
        .filter(|l| {
            let lower = l.to_ascii_lowercase();
            lower.contains("error") || lower.contains("panic") || lower.contains("assert")
        })
        .rev()
        .take(5)
        .map(String::as_str)
        .collect();

    let mut out = format!(
        "**Vice-Pascal Tanı Özeti**\n\
        - **Sürüm:** {}\n\
        - **GPU:** {} ({} MB VRAM)\n\
        - **Profil:** {} | {} | {} FPS | Budget: {} MB\n\
        - **Motor:** {}\n\
        - **Donma (>150ms Hitch/Stall):** {} kayıt\n",
        local_version.unwrap_or("Bilinmiyor"),
        gpu.name,
        gpu.vram_mb,
        settings.profile.label(),
        settings.resolution,
        settings.frame_rate,
        settings.stream_budget,
        settings.engine_binary.file_name(),
        hitch_count
    );

    if !error_lines.is_empty() {
        out.push_str("**Son Hatalar:**\n```text\n");
        for line in error_lines.into_iter().rev() {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("```\n");
    }

    out
}
