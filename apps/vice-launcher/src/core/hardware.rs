use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileTier {
    Vram10Plus,
    Vram8,
}

impl ProfileTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Vram10Plus => "10–11 GB+ (GTX 1080 Ti)",
            Self::Vram8 => "8 GB (GTX 1070 / 1080)",
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct GpuInfo {
    pub name: String,
    pub vram_mb: u64,
    pub vendor_id: u32,
    pub recommended_tier: ProfileTier,
    pub detected: bool,
}

impl Default for GpuInfo {
    fn default() -> Self {
        Self {
            name: "Bilinmeyen GPU".to_string(),
            vram_mb: 0,
            vendor_id: 0,
            recommended_tier: ProfileTier::Vram8,
            detected: false,
        }
    }
}

/// Detects the primary discrete GPU via DXGI and recommends a VRAM profile.
pub fn detect_primary_gpu() -> GpuInfo {
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(f) => f,
        Err(_) => return GpuInfo::default(),
    };

    let mut best: Option<GpuInfo> = None;
    let mut index: u32 = 0;

    loop {
        let adapter: IDXGIAdapter1 = match unsafe { factory.EnumAdapters1(index) } {
            Ok(a) => a,
            Err(_) => break,
        };
        index += 1;

        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };

        let is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
        if is_software || desc.VendorId == 0x1414 {
            continue;
        }

        let raw_name = String::from_utf16_lossy(&desc.Description);
        let name = raw_name.trim_end_matches('\0').trim().to_string();
        let vram_mb = (desc.DedicatedVideoMemory as u64) / (1024 * 1024);

        let candidate = GpuInfo {
            name: if name.is_empty() {
                "Harici GPU".to_string()
            } else {
                name
            },
            vram_mb,
            vendor_id: desc.VendorId,
            recommended_tier: if vram_mb >= 9500 {
                ProfileTier::Vram10Plus
            } else {
                ProfileTier::Vram8
            },
            detected: true,
        };

        let replace = match &best {
            None => true,
            Some(prev) => candidate.vram_mb > prev.vram_mb,
        };
        if replace {
            best = Some(candidate);
        }
    }

    best.unwrap_or_default()
}
