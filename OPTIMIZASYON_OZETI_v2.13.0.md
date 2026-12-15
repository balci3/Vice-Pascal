# Vice-Pascal v2.13.0 — Optimizasyon Özeti ve Öğrenilen Dersler (14.12.2026)

Bu belge, yazılımsal Mesh Shader emülasyonu kullanan (Pascal / GTX 1080 Ti) sistemlerde dış mekân ve araç sürüşü sırasındaki düşük FPS, kare süresi dalgalanmaları ve anlık takılmaları çözmek için yapılan ölçümleri, kod yamalarını ve çıkarılan teknik dersleri özetler.

---

## 1. Başlangıç Durumu ve Teşhis

- **Başlangıç (`test-A1`, 160 MB ring, `LARP_SKIP_SHADOW_MESH=far`):**
  - Yoğun dış mekân (`~9.057 draw/kare`): **81.7 ms medyan** (**12.2 FPS**), `P95: 86.2 ms`
  - 65k draw penceresi başına: **11.317 flush** (`B = 5.8 draw/flush`), **6.480 ring wrap**, **88.275 D3D12 barrier**, **265.3 MB epoch kopyası**
- **Ana Darboğazlar:**
  1. **Ring Wrap & Slot Sıfırlama:** Her vertex/index wrap olduğunda el değmemiş slotlar da sıfırlanıyor, her seferinde `40 KiB CopyBufferRegion` + 6 barrier tetikleniyordu.
  2. **Gereksiz Batch Flush'ları:** Compute shader'ın okumadığı grafik-tarafı sabit durumlar (`viewport`, `scissor`, `blend`, `stencil`, `depth_bounds`) ve `ps_stores` (pixel shader UAV yazımları) her değişimde tüm compute→graphics batch'ini zorla flush ediyordu.
  3. **Sürüş / Kamera Dönüşü Takılmaları:** `LARP_MAX_RESIDENT_PSOS=4096` tavanı dolduğunda PSO eviction/yeniden derleme döngüsü 2.2 sn'ye varan donmalar üretiyordu; `LARP_HALF_SHADOW=1` ise kareler arası 45–55 ms testere dalgası yaratıyordu.

---

## 2. Yapılan Kod ve Yapılandırma İyileştirmeleri

### A. Rust Motor Yamaları (`crates/larp-gpu/src/mesh_emul.rs`, `draw.rs`)
1. **`LARP_MESH_EMU_KEEP_SLOTS=1`:** Vertex/index wrap olduğunda kullanılmamış args/counters slotları korunur; yalnızca `SLOTS_PER_BANK` (4096) dolduğunda chunk sıfırlaması yapılır.
2. **`LARP_MESH_EMU_DEFER_FIXED=1`:** `set_viewports`, `set_scissors`, `set_blend_factor`, `set_stencil_ref`, `set_depth_bounds` çağrıları açık mesh batch'ini flush etmek yerine `DeferredFixedOp` olarak kuyruğa alınır ve replay sırasında tam çizim indeksinde uygulanır.
3. **`LARP_MESH_EMU_DEFER_PS_STORES=1`:** Pixel shader UAV yazımı içeren çizimlerde her draw sonrası zorunlu batch flush'ı kaldırıldı (`list.rs` içindeki `ResourceBarrier` / copy / clear sınırları zaten güvenliği sağlar).
4. **Ring Tavanı & Telemetri:** `MAX_RING_MB` üst sınırı `512 → 1536 MiB` yükseltildi; her 65k draw penceresine sıfır maliyetli `reasons(...)` ve `alloc(...)` sayaçları eklendi.

### B. Başlatıcı ve Profil Ayarları (`PLAY.cmd`, `options.ini`)
- **Çözünürlük & Keskinlik:** `1664×936` + **FSR Quality (`0.667`)** (`~1104×624` iç çözünürlük) — Test C'de piksel maliyetinin (`b ≈ 0`) ihmal edilebilir olduğu doğrulandığı için görüntü kalitesinden ödün verilmedi.
- **Gölge & Frame Pacing:** `LARP_SKIP_SHADOW_MESH=1`, `LARP_HALF_SHADOW=0` (testere dalgası kaldırıldı), `LARP_MAX_RESIDENT_PSOS=0` (eviction donmaları kaldırıldı).
- **Ring & Bellek Dengesi:** `LARP_MESH_EMUL_RING_MB=512`, `LARP_MESH_EMUL_INDIRECT_GROUPS=256`, `stream_budget = 2600`, `LARP_TEXTURE_UPLOAD_MB=192`, `LARP_MESH_EMU_MEMO=0`.

---

## 3. Ölçülen Sonuçlar (Öncesi vs Sonrası)

| Metrik (65k draw penceresi) | Başlangıç (`test-A1`) | **v2.13.0 (`larp-opt`)** | Değişim |
|---|---:|---:|---:|
| **Flush sayısı** | 11.317 | **1.103 – 1.711** | **-%85** |
| **Flush Başına Draw (`B`)** | 5.8 | **41.4 – 60.2** | **~7x–10x artış** |
| **Ring Wrap sayısı** | 6.480 | **405 – 1.005** | **-%85 ile -%94** |
| **D3D12 Barrier sayısı** | 88.275 | **8.491 – 11.946** | **-%86 ile -%90** |
| **Epoch Kopyası** | 265.3 MB | **20.6 – 25.0 MB** | **-%91** |
| **Kare Süresi (Dış Mekân)** | 81.7 ms (12.2 FPS) | **33.3 – 49.4 ms (20–30 FPS)** | **-32 ile -48 ms** |
| **Kareler Arası Sapma** | 45–55 ms dalga | **0.6 – 1.6 ms** | **Pürüzsüz akış** |

---

## 4. Öğrenilen Temel Dersler

1. **Tek Değişken Kuralı:** Aynı anda birden fazla ayarı değiştirmek hangi ayarın ne kadar kazandırdığını gizler; her değişiklik tekil A/B testiyle doğrulanmalıdır.
2. **Önce Ölç, Sonra Kod Yaz:** `reasons(...)` sayacı eklenmeden önce wrap'lerin tek suçlu olduğu sanılıyordu; sayaçlar flush'ların %50'sinin `fixed`, %61'inin `ps_stores` kaynaklı olduğunu kanıtladı.
3. **Sıfır Hit Veren Optimizasyon Zarardır:** `LARP_MESH_EMU_MEMO=1` bu oyunda `%0` isabetle her draw'da gereksiz hash maliyeti üretiyordu; ölçümle tespit edilip kapatıldı.
4. **VRAM Tavanını Aşmamak:** Büyük ring/stream bütçeleri boş VRAM varken faydalıdır, ancak sınırı aştığında sağa sola dönüşlerde WDDM PCIe sayfalama takılmalarına yol açar.
5. **Kalan Tekil Takılmalar:** Motor/GPU tarafı temizlendikten sonra görülen nadir 1.5–2.6 sn'lik takılmaların `0 pipelines made` ile oyun içi ilk kez tetiklenen `dstorage` varlık açılışlarından kaynaklandığı doğrulandı.

---

## 5. Dağıtım ve Kaynaklar

- **GitHub Dalı:** `vice-pascal-opt` (commit `28dbb97`)
- **Release Paketi:** `Vice-Pascal-2.13.0.zip` (`76.4 MB`, `SHA256: CFBD912C2FB63BADBF3CECF44990C509E15565A69382CF959F0B59B9A993D476`)
- **Release Sayfası:** https://github.com/balci3/Vice-Pascal/releases/tag/v2.13.0
