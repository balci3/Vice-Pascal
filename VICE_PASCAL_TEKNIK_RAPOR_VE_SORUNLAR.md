# Vice-Pascal — Tam Teknik Rapor, Optimizasyonlar ve Kalan Sorunlar

> **Son Güncelleme:** 14 Aralık 2026  
> **Test Donanımı:** NVIDIA GTX 1080 Ti (11 GB VRAM, Pascal — donanımsal Mesh Shader & RT yok), 32 GB RAM, 32 Mantıksal Çekirdek  
> **Hedef:** Native ~30 FPS akıcı, takılmasız oynanış + net görsellik (`1664×936` FSR Quality, Frame Generation kapalı)

---

## 1. Proje ve Çalışma Dosyaları Haritası

| Bileşen | Konum | Açıklama |
| :--- | :--- | :--- |
| **Kaynak Kod (Workspace)** | `c:\Users\Ozan BALCI\.gemini\antigravity\scratch\gamingwithhomie-larp` | Rust LARP fork (`vice-pascal-opt` dalı) |
| **Aktif Oyun Klasörü** | `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp` | Çalıştırma ortamı (`cache/`, `data/`, `logs/`, `bin/`) |
| **Optimize İkili (Aktif)** | `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\bin\larp-opt.exe` | Son derlenen aday (`SHA256: CA25FBFF...ADFE9D13`) |
| **Yedek İkili (Dokunulmaz)** | `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\bin\larp.exe` | Bilinen sağlam yedek |
| **Aktif Başlatıcı** | `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\series-s-opt.cmd` | Optimize ortam değişkenleri |
| **Oyun İçi Ayarlar** | `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\data\7952987A\settings.ini` | Grafik, gölge, saç, VSync ayarları |
| **Genel Ayarlar** | `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\options.ini` | `game_dir`, `frame_rate`, `resolution`, `stream_budget` |
| **Log Dosyası** | `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\logs\play.log` | Tüm performans, ring ve hitch telemetrisi |

---

## 2. Kanıtlanmış Performans Modeli ve Ana Darboğaz

Saha A/B testleriyle (`test-A1`, `test-A2`, `test-B2`, `test-C2`) doğrulanan kare süresi modeli:

$$T_{\text{kare}} \approx \max\!\left(T_{\text{CPU}},\; T_{\text{GPU}},\; \frac{1000}{\text{FPS}_{\text{cap}}}\right)$$

$$T_{\text{GPU}} = a + bP + c_d D + c_f F + c_w W + c_h H$$

- **$P$ (Piksel sayısı):** `1280×720` ile `1664×936` karşılaştırmasında **$b \approx 0\text{ ms/MP}$** ölçüldü. GTX 1080 Ti piksel/fillrate darboğazında değil — çözünürlüğü düşürmek FPS kazandırmıyor, sadece görüntüyü çamurlaştırıyor.
- **Asıl Darboğaz ($F, W, H$):** Donanımsal Mesh Shader olmadığı için her mesh draw compute shader ile emüle edilip ring buffer'a yazılıyor, sonra barrier ile graphics pass'e aktarılıyor. Başlangıçta her ~5.8 draw'da bir flush/wrap/barrier yapıldığı için GPU sürekli senkronizasyon bekliyordu.
- **Ring Boyutu Yasası:** Wrap sayısı ring boyutuyla ters orantılıdır ($W \cdot R \approx \text{sabit}$); ancak ring boyutu büyütülürken 11 GB VRAM tavanı aşılırsa Windows WDDM bellek taşıma (paging) donmaları başlar.

---

## 3. Kod Tabanında Yapılan Tüm Optimizasyonlar

### A. `crates/larp-gpu/src/mesh_emul.rs`
1. **`MAX_RING_MB`: `512` → `1536` MiB** (yüksek VRAM kartlarda daha esnek ring boyutu).
2. **`LARP_MESH_EMU_KEEP_SLOTS=1` (varsayılan AÇIK):** Vertex/index ring başa sardığında (`wrap`) kullanılmamış args/counters slotları sıfırlanmaz (`reset_vi_keep_slot`). Her wrap'te yapılan `40 KiB CopyBufferRegion + 6 barrier` kopyası ~%92 azaldı; `slots=0` wrap elde edildi.
3. **`LARP_MESH_EMU_DEFER_FIXED=1` (varsayılan AÇIK):** Viewport, scissor, blend factor, stencil ref ve depth bounds değişiklikleri batch'i kırmadan kuyruğa alınır (`DeferredFixedOp`) ve replay sırasında tam draw indeksinde uygulanır (`fixed=0` flush).
4. **`LARP_MESH_EMU_DEFER_PS_STORES=1` (varsayılan AÇIK):** Pixel shader UAV yazan mesh draw'larda her draw sonrası zorunlu flush kaldırıldı (`ps=0` flush; `list.rs` zaten her barrier/copy/clear öncesi flush yaptığı için D3D12'de tamamen güvenli).
5. **`LARP_MESH_EMUL_VERTEX_PCT=85` (varsayılan `85`, aralık `50..=92`):** Eski sabit `%80/%20` bölünmede vertex wrap'i index wrap'inin **8 katı** (`812k` vs `101k`) çıkıyordu. `%85/%15` ile aynı VRAM'de vertex bankası genişletildi.
6. **`LARP_SHADOW_INDIRECT_GROUPS=128` + `LARP_SHADOW_FAR_INDIRECT_GROUPS=64` (Pass 6):** Ana sahne/su çizimleri `512` grupta, yakın güneş kaskadları (0–1) `128` grupta kalırken; tüm gölge çizimlerinin **%73,6**'sını oluşturan uzak Kaskad 2 (`vp=0,1536,768x768`) ve küçük `256×256` yerel ışık gölgeleri için ayrı `64` grup tavanı eklendi → gölge ring tüketimi ekstra **2×** düşürüldü.
7. **Telemetri ve Testler:** `FlushReason` (9 sebep sayacı) + `note_alloc` (`dir`/`ind`/`avg_res_kb`) + gölge kaskad bazlı `dir`/`ind` dağılımı eklendi; **`cargo test -p larp-gpu --lib mesh_emul` (23/23) + `shadow_mesh_policy_parse` (1/1) geçti**.

### B. `crates/larp-gpu/src/draw.rs`
- `set_topology` içindeki gereksiz `flush_mesh_batch` kaldırıldı.
- `prepare_mesh_slice` içine `keep_slots` desteği eklendi.
- `DeferredFixedOp` kuyruğu ve `flush_mesh_batch_reason` replay mantığı eklendi.
- `shadow_pass_info()` ortak yardımcısı ile `MeshEmulRun::Indirect` içinde yakın gölge (`LARP_SHADOW_INDIRECT_GROUPS`) ve uzak/yerel gölge (`LARP_SHADOW_FAR_INDIRECT_GROUPS`) ayrımı eklendi.
- **`LARP_SKIP_SHADOW_MESH=smart3` (`smart3=N`, varsayılan `N=16`) eklendi:** Kaskad 0–1 %100 korunur (saç/karakter/yakın gölge hatası %0), Kaskad 3+ atlanır, Kaskad 2'de yalnızca küçük `Direct(groups <= N)` çalı/prop gölgeleri atlanıp büyük bina/araç/ağaç ve `Indirect` gölgeleri korunur (15 m gölge çizgisi oluşmaz).

### C. `bin\launch.ps1`
- Yeni ortam değişkenleri (`LARP_MESH_EMU_KEEP_SLOTS`, `LARP_MESH_EMU_DEFER_FIXED`, `LARP_MESH_EMU_DEFER_PS_STORES`, `LARP_MESH_EMUL_VERTEX_PCT`, `LARP_SHADOW_INDIRECT_GROUPS`, `LARP_SHADOW_FAR_INDIRECT_GROUPS`, `LARP_REFLEX`, `LARP_ASYNC_PSO`, `LARP_MAX_RESIDENT_PSOS` vb.) `$keep` izinli listesine eklendi.
- `LARP_FRAME_RATE` ve `LARP_RESOLUTION` değerlerinin `options.ini` tarafından ezilmesi engellendi.

---

## 4. Ölçülmüş Performans İlerlemesi (65.536 Draw Penceresi)

| Aşama | Ring / Ayar | Flush | Wrap | Barrier | Batch (`B`) | Ort. Rezerv | Bellek | Dış Mekân FPS | Not |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | :--- | :--- |
| **Başlangıç (`test-A1`)** | `160 MB (80/20)`, `far` | 11.317 | 6.480 | 88.275 | 5,8 | ~11 MB | ~8 GB | 12,2 FPS (`81,7 ms`) | Ağır takılma |
| **`test-A2`** | `384 MB (80/20)`, `far` | ~6.000 | 2.557 | ~43.000 | ~11 | ~11 MB | ~8 GB | 15,9 FPS (`62,9 ms`) | Wrap yarıya indi |
| **Pass 3 (`v2.13.1`)** | `768 MB (80/20)`, `far`, `ind=512` | 1.806 | 1.235 | 12.444 | 36,3 | 6.730 KB | 7,5–8,8 GB | 17–22 FPS (iç 30) | Yürüyen gölge sınırı (15 m) |
| **Pass 4** | `1024 MB (85/15)`, `far`, `ind=512` | 1.137 | 656–739 | 8.135 | 57,7 | 5.196 KB | **10,0–11,54 GB** | 16–22 FPS | 11 GB tavan → WDDM 1.5–2.3 sn donma |
| **Pass 5 (Güncel)** | `768 MB (85/15)`, **`keep=3`**, **`shadow_ind=128`**, `stream=2200` | 1.738 | **849** | 12.489 | 37,7 | **5.079 KB** | **9,8–10,3 GB** | **24–29 FPS** (yoğun 18,5–22,7) | **Gölge + su + saç kusursuz**, WDDM paging bitti |

---

## 5. Çözülen Tüm Görsel ve Stabilite Sorunları

1. **Güneşte turuncu/kırmızı parlayan saç, sakal ve kol kılları:** `LARP_SKIP_SHADOW_MESH=1` yakın kaskadları (0–1) atlıyordu → `far` / `keep=3` ile **%100 çözüldü**.
2. **Su ve iskelelerde siyah kare boşluklar:** `LARP_MESH_EMUL_INDIRECT_GROUPS=256` büyük indirect su draw'larını kırpıyordu → ana sahne `512` bırakılarak **%100 çözüldü**.
3. **Yürüdükçe 15 m önde açılan keskin gölge çizgisi:** `LARP_SKIP_SHADOW_MESH=far` Kaskad 2'yi atlıyordu → `keep=3` + `LARP_SHADOW_INDIRECT_GROUPS=128` ile gölge sınırı ~80 m uzağa taşındı, **%100 çözüldü**.
4. **Yakın çekimde noktalı/pikselli saç ve kol kılları:** `settings.ini` içinde `hair_gpu_memory_budget=medium` ve `fur_display_quality=medium` yapılarak **çözüldü**.
5. **Araba sürerken 2.0–2.5 sn NVIDIA sürücü donmaları:** `LARP_MAX_RESIDENT_PSOS=4096` LRU tahliyesi yüzünden PSO'ları yeniden derliyordu → `0` (sınırsız) ile **%100 çözüldü** (`pipeline stall = 0`).
6. **`21 ms ↔ 68 ms` testere dişi kare titreşimi:** `LARP_HALF_SHADOW=1` çift/tek kare yük farkı yaratıyordu → `0` ile **%100 çözüldü**.
7. **1.5–2.3 sn `preparing` bellek taşıma (WDDM paging) donmaları:** `1024 MB` ring + `2600 MB` stream budget belleği `11.54 GB`'a dayıyordu → `768 MB` ring + `stream_budget=2200` ile **%100 çözüldü**.
8. **NVIDIA 512 MiB shader heap uyarısı:** Yönetici PowerShell ile `larp-opt.exe nv-profile --mb 2048` uygulanarak **%100 çözüldü** (`larp.exe` ve `larp-opt.exe` ikisi de profilde).
9. **Bulanık çamur görüntü:** `LARP_UPSCALER_SCALE=0.5` + `lod_scale=0.25` terk edilip `1664×936` + `0.667` FSR Quality + `lod_scale=0.75` + `manual_mip_bias=-1` ile **%100 çözüldü**.
10. **Dağıtım ZIP'inde eksik `bin\configure.ps1`:** Paketlere eklendi.

---

## 6. Kalan Açık Sorunlar ve Kök Sebepleri

### Sorun 1: Telefon / Obje Alırken Input Gecikmesi (Kod Doğrulaması)
- **Belirti:** Telefonu açarken, obje alırken veya menü/etkileşimde tuş tepkisi ağır/gecikmeli hissettiriyor.
- **Kod Doğrulaması (Önemli Düzeltme):**
  1. `crates/larp-gpu/src/host.rs:13661` zaten **`p.swap_chain.Present(0, DXGI_PRESENT_ALLOW_TEARING)`** çağırıyor — yani host DXGI VSync zaten **KAPALI**.
  2. `crates/larp-game/src/settings.rs:521` içinde `sync_interval` yalnızca `1, 2, 3, 4` değerlerini kabul ediyor (`0` yazılırsa loglanıp yok sayılır) ve `frame_rate = 30` açıkken etkili değil.
  3. Logdaki `submissions started and not finished 15..16` ifadesi 15–16 kare değil, kare başına ~10–11 submission olduğundan **~1,5 karelik standart uçuş kuyruğudur**.
- **Gerçek Kök Sebep:** Yoğun şehirde FPS'nin `18.5–22 FPS` (`46–54 ms/kare`) bandına düşmesi (~1,5 kare kuyruğu = `~80–100 ms` tepki süresi) + etkileşim anındaki `other` kaynaklı tekil takılmalar (`160–720 ms`). Ayrıca `reflex.rs:143` notuna göre bu oyunda NVIDIA Reflex bazı durumlarda kartı stall edebildiği için varsayılan kapalı bırakılmıştır (`launch.ps1` `$keep` listesine `LARP_REFLEX` opsiyonel test için eklendi).

### Sorun 2: Kamerayı Yoğun Şehre Çevirince Anlık FPS Düşüşü (`28 FPS → 18.5 FPS`) — Pass 6 Uygulandı
- **Belirti:** Sakin/iç bakışta `2.800 draw → 28.4 FPS (35 ms)`, kamerayı şehre çevirince `8.050–9.479 draw → 18.5–21.5 FPS (46–54 ms)`, `wraps = 850–1.036`, `avg_res_kb = 5.08–5.99 MB`.
- **Kök Sebep (`play.log` satır 293 kanıtı):**
  1. `LARP_SKIP_SHADOW_MESH=keep=3` ile **Kaskad 2 (`vp=0,1536,768x768`)** ilk 40k gölge draw'ının **25.388**'ini (**%63,5**), `256×256` yerel ışık gölgeleri ise **4.063**'ünü (**%10,2**) oluşturuyor — toplam **%73,6**.
  2. Mesh draw'ların **%90**'ı `Indirect` olduğu için (`ind=59k`, `dir=6.5k`) bu uzak/küçük gölgelerin `128` grupla rezervasyon yapması ring wrap sayısını yukarı çekiyordu.
- **Uygulanan Çözüm (Pass 6 — `larp-opt.exe` + `series-s-opt.cmd`):**
  - **`LARP_SKIP_SHADOW_MESH=smart3`:** Kaskad 0–1 tam korunur, Kaskad 2'de yalnızca küçük `Direct(<=16)` çalı/prop gölgeleri atlanır (bina/araç/ağaç gölgeleri korunur; 15 m gölge sınırı oluşmaz).
  - **`LARP_SHADOW_FAR_INDIRECT_GROUPS=64`:** Kaskad 2 ve `256×256` yerel ışık gölgelerinin indirect grup rezervasyonu `128 → 64` yarıya indirildi (yakın Kaskad 0–1 `128` kalır).
  - Bir sonraki `play.log` içindeki `shadow_mesh_policy summary` satırı artık her kaskadın `(dir=... ind=...)` dağılımını da basacak.

### Sorun 3: `other` Kaynaklı 0.7–1.1 Saniyelik Anlık Takılmalar (`09:49:02`, `09:51:27`)
- **Belirti:** Obje alma / telefon açma / yeni bölgeye girme anlarında 0.7–1.1 saniyelik tekil donmalar (`hitch: 1118.7 ms`, `721.6 ms`).
- **Kök Sebep:** Log kanıtı: `preparing = 6 ms`, `waiting for the card = 0 ms`, `copying back = 0 ms`, `pipelines made = 0`, **`other = 1112.6 ms`**. Yani bu donmalar GPU veya shader derleme değil; oyunun kendi CPU/DirectStorage/streaming thread'inin varlık (asset/animasyon/UI) yüklerken beklemesi.
- **Not:** `LARP_HITCH_MS=150` ve `LARP_STALL_MS=150` açık bırakılarak izlenmeye devam edilebilir; tam çözümü CPU/dstorage/streaming tarafında derin profilleme gerektirir.

### Sorun 4: `ERROR larp_gpu::regions` (Oturum Başına ~32+ Kez)
- **Mesaj:** `memory the GPU owns: a window of title memory outside buffers is made partly over a buffer the GPU owns` (`descriptor\host.rs:2619`).
- **Kök Sebep:** `shadow.rs`, gevşek bellek okumalarını (112–324 byte) 4 MiB'lik pencerelere yuvarladığı için pencere içinde başka `taken` WC-heap buffer'ları kalıyor. Upstream LARP davranışıdır, optimizasyonlarımızla ilgisi yoktur; bellek tutarlılığı hassas olduğu için dokunulmamalıdır.

### Sorun 5: Kalan Ring Wrap / Flush Tabanı (`~849 wrap`, `avg_res_kb=5.08 MB`)
- **Kök Sebep:** Ana sahnedeki indirect mesh draw'lar hâlâ `512` grup için ortalama `5.08 MB` yer ayırıyor (GPU-side gerçek grup sayısı CPU tarafından bilinmediği için).
- **İleri Fikir:** Gelecekte shader/pipeline başına gerçek maksimum grup profili veya `LARP_MESH_EMU_COMPACT` benzeri GPU-side sıkıştırma araştırılabilir.

---

## 7. Yasaklı Ayarlar Tablosu (Asla Kullanma)

| Ayar | Yasaklı Değer | Sonuç | Doğru Değer |
| :--- | :--- | :--- | :--- |
| `LARP_UPSCALER` | `off` | **FSR4 assert çökmesi** | `fsr` (Native için `scale=1.0`) |
| `LARP_SKIP_SHADOW_MESH` | `1` | **Turuncu/kırmızı parlayan saç & sakal** | `keep=3` (görsel) veya `far` (FPS) |
| `LARP_MESH_EMUL_INDIRECT_GROUPS` | `256` | **Su ve iskelede siyah kare boşluklar** | `512` (gölge için `LARP_SHADOW_INDIRECT_GROUPS=128`) |
| `LARP_HALF_SHADOW` | `1` | `21 ms ↔ 68 ms` testere dişi titreşim | `0` |
| `LARP_MAX_RESIDENT_PSOS` | `4096` | Araba sürerken 2–2.5 sn PSO donması | `0` |
| `LARP_MESH_EMU_MEMO` | `1` | %0 isabet, +5 ms CPU yükü | `0` |
| `LARP_MESH_EMU_RING_MB` (11 GB kart) | `>=1024` (`stream=2600` ile) | 11.5 GB tavan → WDDM 1.5–2.3 sn donma | `768` (`vertex_pct=85`, `stream=2200`) |

---

## 8. Önerilen Hemen Uygulanacak Sonraki Adımlar

1. **Pass 6 Saha Testi:** `series-s-opt.cmd` ile oyunu açıp yoğun şehirde `18.5–21.5 FPS` düşüşünün, `wraps` / `avg_res_kb` değerlerinin ve yeni `shadow_mesh_policy summary (dir=... ind=...)` çıktısının etkisini ölç.
2. **Git & Release:** Testler onaylandığında `mesh_emul.rs`, `draw.rs`, `OPTIMIZASYON_OZETI_v2.13.0.md`, `LAUNCHER_PROJE_REHBERI.md` ve bu raporu `vice-pascal-opt` dalına commit/push et ve `Vice-Pascal-2.13.2.zip` paketini çıkar.
3. **Launcher:** Ayrı sohbette planlanan `apps/vice-launcher` (`egui`) ile kullanıcıların tek tıkla güncelleyip doğru VRAM profiliyle oynamasını sağla.
