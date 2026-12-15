# Vice-Pascal Launcher — Model & Geliştirme Proje Rehberi

> **Bu dosya ne içindir?**
> Yeni bir sohbette **Vice-Pascal Launcher** (otomatik güncelleyici + tek tık kurulum/başlatıcı) geliştirilirken yapay zeka modelinin projeyi, klasör yapısını, bilinen teknik kısıtları ve doğrulanmış performans ayarlarını hatasız bilmesi için hazırlanmıştır.

---

## 1. Proje Özeti ve Hedef

**Vice-Pascal**, donanımsal Ray Tracing ve Mesh Shader desteği olmayan NVIDIA Pascal (GTX 1070 / 1080 / 1080 Ti vb.) ekran kartlarında LARP uyumluluk katmanıyla oyunu (`game_scarlett_master.exe`, Title ID `7952987A`) akıcı çalıştırmak için geliştirilmiş optimize sürümdür.

**Launcher'ın temel amacı:**
1. Son kullanıcıların ZIP indirip yanlış klasöre çıkarma veya eksik dosya (`bin\configure.ps1` vb.) yaşama sorununu tamamen bitirmek.
2. **GitHub Releases** üzerinden tek tıkla güncelleme yapmak — **kullanıcının kayıtlarını, shader önbelleğini ve ayarlarını asla bozmadan**.
3. Ekran kartı VRAM boyutuna göre doğru optimizasyon profilini otomatik seçip oyunu tek tıkla başlatmak.

**GitHub Deposu:**
- Repo: `https://github.com/balci3/Vice-Pascal`
- Son sürüm API: `https://api.github.com/repos/balci3/Vice-Pascal/releases/latest`
- Aktif geliştirme dalı: `vice-pascal-opt`

---

## 2. Teknoloji Önerisi

Launcher hafif, tek dosya (portable) ve ek kurulum gerektirmeyen yapıda olmalıdır:
- **Seçenek A (Önerilen): Rust + `eframe`/`egui`** (mevcut LARP reposuyla aynı dil, ~3–5 MB tek `.exe`, WebView2 bağımlılığı yok, `reqwest` + `zip` + `sha2` + Windows DXGI/UAC API'leri kolay).
- **Seçenek B: Tauri v2 (Rust backend + HTML/Tailwind v4 UI)** (modern masaüstü arayüzü, ~10 MB).
- **Seçenek C: C# .NET 8 WPF (single-file self-contained)**.

> **Tasarım Kuralı:** Arayüz tasarımına başlamadan önce mutlaka kullanıcıya **renk paleti, tema (koyu/açık/Vice City neon/minimal kurumsal) ve teknoloji seçimi** sorulmalıdır.

---

## 3. Klasör Yapısı ve Güncelleme Güvenlik Kuralları

Vice-Pascal kurulum klasörü (ör. `%LOCALAPPDATA%\CNF-Larp` veya kullanıcının seçtiği klasör) şu yapıdadır:

### ASLA Silinmeyecek / Üzerine Yazılmayacak Klasör ve Dosyalar (Kullanıcı Verisi)
- `cache/` → DirectStorage ve ~88.800 derlenmiş pipeline önbelleği (GB'larca veri, asla silinmez)
- `data/` → Oyun kayıtları (`data\7952987A\storage`) ve oyun içi `settings.ini`
- `options.ini` → Kullanıcının `game_dir`, `frame_rate`, `resolution`, `stream_budget`, `licenses` ayarları
- `controls.ini` ve `bindings.ini` → Kullanıcının özel tuş atamaları
- `logs/` → `play.log` dosyaları

### Güncellemede Değiştirilecek Dosyalar (Release ZIP İçeriği)
- `bin/` → `larp.exe`, `D3D12\D3D12Core.dll`, `fsr\`, `SDL3.dll`, `WINMM.dll`, `shader-replace\`, `launch.ps1`, `configure.ps1`, `options.ps1`, `libraries.ps1`
- Kök dizindeki `.cmd` ve `.txt` dosyaları (`PLAY.cmd`, `configure.cmd`, `precompile.cmd`, `README.txt` vb.)

### Güvenli Güncelleme Akışı (Zorunlu)
1. `https://api.github.com/repos/balci3/Vice-Pascal/releases/latest` üzerinden `tag_name` ve `.zip` asset URL'sini oku (yalnızca `https://github.com/` ve `https://objects.githubusercontent.com/` alan adlarına izin ver).
2. Yerel sürüm dosyası (`version.txt` veya `BUILD.txt`) ile karşılaştır.
3. ZIP'i geçici klasöre indir, mümkünse SHA-256 doğrula.
4. **Zip Slip koruması:** Arşiv içindeki `..` veya kök dizin (`/`, `C:\`) içeren yolları kesinlikle reddet.
5. `larp.exe` çalışıyorsa kullanıcıyı uyar, güncellemeyi başlatma.
6. Yalnızca izinli liste (`bin/**`, `*.cmd`, `README.txt`, `BUILD.txt`) dosyalarını atomik olarak güncelle; `cache/`, `data/`, `logs/`, `options.ini`, `controls.ini`, `bindings.ini` dosyalarına dokunma.

---

## 4. Temel Launcher Ekranları ve Özellikleri

1. **Ana Ekran (Play & Durum):**
   - Kurulu sürüm vs GitHub'daki son sürüm + **"Güncelle"** butonu (indirme/çıkarma ilerleme çubuğu).
   - Algılanan GPU adı ve VRAM miktarı (DXGI üzerinden) + önerilen profil etiketi (`8 GB` / `10–11 GB+`).
   - Büyük **"OYNA (Series S Optimize)"** butonu ve isteğe bağlı **"Yedek / Güvenli Mod"** seçeneği.
   - Son oturum durumu + **"Logu Aç (`play.log`)"** ve **"Discord İçin Log Özeti Kopyala"** butonu.

2. **İlk Kurulum Sihirbazı / Araçlar:**
   - **Oyun Klasörü Seç:** `game_scarlett_master.exe` dosyasının bulunduğu klasörü doğrula ve `options.ini` içine yaz.
   - **Shader Önbelleği Hazırla (`Precompile`):** İlerleme çıktısını canlı göster. **Kritik:** Precompile mutlaka oyunla **birebir aynı shader ortam değişkenleriyle** (`LARP_MESH_SEMANTIC=0`, `LARP_NOMESH_INTERP=1`, `LARP_MESH_MULTIPASS=0`, `LARP_NO_VIGNETTE=0`, `LARP_NO_DOF=0`) ve `--jobs 12` (veya CPU çekirdek sayısına göre) çalıştırılmalıdır.
   - **NVIDIA Shader Heap (2048 MiB) Ayarla:** Tek tıkla UAC (Yönetici izni) isteyerek `larp.exe nv-profile --mb 2048` komutunu çalıştır. (`-137` hatası yönetici izni eksikliği veya sürücü kilididir; kullanıcıya anlaşılır mesaj göster.)

3. **Ayarlar Ekranı (Basit + Gelişmiş Sekme):**
   - **Profil Seçimi:** `Otomatik (VRAM'e göre)`, `10–11 GB+ (GTX 1080 Ti)`, `8 GB (GTX 1070/1080)`, `Özel`.
   - **Çözünürlük:** `1664x936` (önerilen), `1280x720`, `1920x1080`.
   - **FSR Ölçeği:** Kalite (`0.667`), Dengeli (`0.588`), Performans (`0.500`), Native (`1.0`).
   - **FPS Limiti:** `30` (önerilen), `40`, `60`.
   - **Görsel İnce Ayarlar:** `LARP_EXPOSURE` (`0.25`), `LARP_SHADOW_LIFT` (`0.35`), `LARP_DISPLAY_MODE` (`borderless` / `windowed`).
   - **Tanı Telemetrisi:** `>150 ms Donma Kaydı` (`LARP_HITCH_MS=150`, `LARP_STALL_MS=150` — normal karelerde 0 maliyet).

---

## 5. Kritik Teknik Kısıtlar ve Yasaklı Ayarlar (Ölçümle Kanıtlanmış)

> Bu kurallar GTX 1080 Ti üzerinde gerçek saha testleriyle doğrulanmıştır. Launcher bu yasaklı değerleri **asla varsayılan yapmamalı** ve kullanıcı seçerse uyarmalıdır.

| Ayar | Yasaklı Değer | Neden Yasak? | Doğru Değer |
| :--- | :--- | :--- | :--- |
| `LARP_UPSCALER` | `off` | Oyun açılışta **FSR4 assert ile çöker**. | `fsr` (Native için `LARP_UPSCALER_SCALE=1.0`) |
| `LARP_SKIP_SHADOW_MESH` | `1` | Yakın gölge kaskadlarını (0–1) atlar; güneşte **saç/sakal/kol kılları turuncu/kırmızı parlar**. | `far` |
| `LARP_MESH_EMUL_INDIRECT_GROUPS` | `256` | Büyük indirect draw'ları kırpar; **su ve iskelede siyah kare boşluklar** oluşur. | `512` |
| `LARP_HALF_SHADOW` | `1` | Çift/tek karelerde `21 ms ↔ 68 ms` testere dişi titreşim yapar. | `0` |
| `LARP_MAX_RESIDENT_PSOS` | `4096` (veya düşük) | Araba sürerken LRU PSO tahliyesi **2.0–2.5 saniyelik donma** yaratır. | `0` (sınırsız) |
| `LARP_MESH_EMU_MEMO` | `1` | %0 isabet oranı, kare başına ~5 ms CPU yükü ekler. | `0` |
| `LARP_MESH_EMU_EPOCH_SHARE` | `1` | Sürücü içi null dereference (`nvwgf2umx`) çökmesi nedeniyle kodda kilitlidir. | `0` |

### `launch.ps1` ve Doğrudan Başlatma Notu
- `bin\launch.ps1`, `$keep` listesinde olmayan tüm `LARP_*` ortam değişkenlerini temizler.
- Launcher oyunu ya doğrudan `bin\larp.exe` üzerinden şu argümanlarla başlatmalıdır:
  ```text
  bin\larp.exe run "<game_dir>\game_scarlett_master.exe" --execute --console series-s --stream-budget <MB> -- -skipToIIS
  ```
  (ve `LARP_CACHE_DIR`, `LARP_DATA_DIR`, `LARP_FSR_PATH`, `LARP_DLSS_PATH`, `LARP_MNK_BINDINGS`, `LARP_OWNED` ortam değişkenlerini kendisi ayarlayıp stdout/stderr çıktısını `logs\play.log` dosyasına yönlendirmelidir)
- Ya da `bin\launch.ps1` çağırıyorsa kullanılan tüm `LARP_*` değişkenlerinin `launch.ps1` içindeki `$keep` dizisinde olduğundan emin olmalıdır.

---

## 6. Doğrulanmış Varsayılan Profiller (`v2.13.1+`)

### Ortak Zorunlu Değişkenler (Tüm Kartlar)
```ini
LARP_MESH_SEMANTIC=0
LARP_NOMESH_INTERP=1
LARP_MESH_MULTIPASS=0
LARP_PIPELINE_WAIT_MS=4
LARP_PIPELINE_RETRY_WAIT_MS=8
LARP_ASYNC_PSO=1
LARP_SKIP_SHADOW_MESH=far
LARP_HALF_SHADOW=0
LARP_MESH_EMU_TIGHT_RESERVE=1
LARP_MESH_EMU_KEEP_SLOTS=1
LARP_MESH_EMU_DEFER_FIXED=1
LARP_MESH_EMU_DEFER_PS_STORES=1
LARP_MESH_EMU_MEMO=0
LARP_MESH_EMUL_INDIRECT_GROUPS=512
LARP_MESH_EMUL_VERTEX_PCT=85
LARP_FRAME_GENERATION=0
LARP_UPSCALER=fsr
LARP_MAX_RESIDENT_PSOS=0
LARP_PSO_IDLE_FRAMES=1800
LARP_NO_VIGNETTE=0
LARP_NO_DOF=0
LARP_EXPOSURE=0.25
LARP_EXPOSURE_SOFT=1
LARP_SHADOW_LIFT=0.35
LARP_DISPLAY_MODE=borderless
LARP_TEX_DIST_SCALE=1.0
LARP_ANISO_MIN=8
LARP_HITCH_MS=150
LARP_STALL_MS=150
```

### Profil 1: 10–11 GB+ VRAM (GTX 1080 Ti vb.)
```ini
LARP_MESH_EMUL_RING_MB=1024
LARP_TEXTURE_UPLOAD_MB=192
LARP_RESOLUTION=1664x936
LARP_UPSCALER_SCALE=0.667
LARP_FRAME_RATE=30
stream_budget=2600
```

### Profil 2: 8 GB VRAM (GTX 1070 / 1070 Ti / 1080)
```ini
LARP_MESH_EMUL_RING_MB=512
LARP_TEXTURE_UPLOAD_MB=128
LARP_RESOLUTION=1280x720
LARP_UPSCALER_SCALE=0.667
LARP_FRAME_RATE=30
stream_budget=2000
```

---

## 7. Yeni Sohbet İçin İlk Adım Önerisi

Yeni sohbette bu dosyayı referans gösterip şöyle başlayabilirsin:
> `@LAUNCHER_PROJE_REHBERI.md dosyasını oku. Vice-Pascal için otomatik güncelleyici ve ayar arayüzlü bir Windows launcher yapacağız. Önce teknoloji ve renk paleti / tema tercihimi sor, sonra planı çıkaralım.`
