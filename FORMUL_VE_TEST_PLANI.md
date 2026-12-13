# Kare Süresi Formülü ve Test Planı (14.12.2026)

Kaynak log: `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\logs\play.log`
Başlatıcı: `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\series-s-port.cmd`

---

## 1. Sorun: Ne Görüyoruz?

`play.log` içindeki ölçümler (aynı çözünürlük, farklı sahneler):

| Draw / kare | Kare süresi | FPS |
|---:|---:|---:|
| 3.307 | 35.3 ms | 28.4 |
| 5.484 | 46.0 ms | 21.7 |
| 6.934 | 56.5 ms | 17.7 |
| 8.597 | 67.7 ms | 14.8 |
| 10.065 | 71.5 ms | 14.0 |

Bu noktalardan geçen doğrusal regresyon (tahmin modeli, nedensel katsayı değil):

$$T \approx 16.48\ \text{ms} + 5.66\ \text{ms} \times \frac{D}{1000}$$

Kare süresi draw sayısıyla güçlü doğrusal ilişki gösteriyor; ancak farklı sahnelerde geometri, shader, gölge ve piksel yükleri de değiştiği için bu doğru tek başına nedensel katsayı olarak kullanılmaz.

Aynı logdaki mesh-emul sayaçları (65.540 draw'luk pencere başına):

| Sayaç | Değer | Kare başına (≈10k draw) |
|---|---:|---:|
| Flush | ~8.900 | ~1.400 |
| Ring wrap | ~3.900 | ~600 |
| Barrier | ~66.000 | ~10.300 |
| Epoch kopyası | ~167 MB | ~26 MB |
| Flush başına draw (B) | 7.3 | – |

---

## 2. Sebep → Sonuç Zinciri

```mermaid
flowchart TD
    A["Kartta donanım mesh shader yok (Pascal)"] --> B["Her mesh draw, compute ile emüle ediliyor"]
    B --> C["Her draw ring buffer'dan slice rezerve ediyor"]
    C --> D["Rezerv, gerçek yazımdan çok büyük (draw başına ~11 MB)"]
    D --> E["Ring çabuk doluyor, wrap oluyor"]
    E --> F["Her wrap'te flush ve barrier"]
    G["ps_stores, heap değişimi, liste sonu"] --> F
    F --> H["GPU her ~7 draw'da durup bekliyor"]
    H --> I["Draw başına maliyet şişiyor (~5.4 µs)"]
    I --> J["10.000 draw = ~54 ms, toplam ~71 ms = 14 FPS"]
    K["Dış mekânda draw sayısı 3k'dan 10k'ya çıkıyor"] --> J
```

| Sebep | Mekanizma | Sonuç |
|---|---|---|
| Donanım mesh shader yok | Mesh draw'lar compute + ring buffer ile emüle ediliyor | Her draw'a ek GPU işi ve senkronizasyon biniyor |
| Slice rezervi aşırı büyük | Indirect draw'larda `512 grup × kayıt` ile körlemesine rezerv ([draw.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/draw.rs#L5959)) | Ring çabuk doluyor, ~600 wrap/kare |
| Wrap | Ring başa sarmadan önce bekleyen iş flush edilip barrier konuyor | GPU paralelliği bozuluyor |
| Wrap dışı flush'lar | `ps_stores`, heap değişimi, liste sonu ([draw.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/draw.rs#L5941-L5953)) | Ring sonsuz büyük olsa bile B en fazla ~13 |
| Dış mekân ve araba | Görünen nesne ve gölge sayısı artıyor | D 3k'dan 10k'ya çıkıyor, FPS 28'den 14'e düşüyor |
| Yeni sokağa girmek | Önceden derlenmemiş pipeline'lar | Anlık 600–2600 ms donma (ayrı sorun, precompile ile azaltıldı) |

**Doğrulanmış ilişki:** Ring 160 MB iken pencere başına ~6.100 wrap, 256 MB iken ~3.900 wrap ölçüldü. 6.100 × 160 ≈ 3.900 × 256 olduğu için wrap sayısı ring boyutuyla ters orantılı (W ∝ D / R). Model bu noktada tutuyor.

---

## 3. Doğru Formül

$$T_{kare} = \max\left(T_{CPU},\ T_{GPU},\ \frac{1000}{\text{fps\_cap}}\right)$$

$$T_{GPU} = a + b \cdot P + c_d \cdot D + c_f \cdot F + c_w \cdot W + c_h \cdot H$$

| Sembol | Anlamı | Nereden gelir |
|---|---|---|
| a | Sabit maliyet (ışık, FSR, UI, post) | Hesaplanır |
| b · P | Piksel maliyeti (P = iç çözünürlükteki piksel sayısı) | Test C |
| D | Kare başına draw sayısı | Logdaki `draws/frame` |
| F | Kare başına flush sayısı | Logdaki `flushes` |
| W | Kare başına ring wrap sayısı | Logdaki `wraps` |
| H | Kare başına barrier sayısı | Logdaki `barriers` |
| c_d, c_f, c_w, c_h | Draw, flush, wrap ve barrier başına maliyetler | Tek değişkenli testler + GPU timestamp |

> **Önemli not:** Test B tek başına saf draw maliyeti ($c_d$) ile flush/barrier maliyetini ($c_f, c_h$) ayıramaz; sadece birleşik draw başına maliyeti ($k_d$) verir. $c_f$ ve $c_h$'yi ayırmak için $F/D$ veya $H/F$ oranının değiştiği ek bir test (veya `LARP_CARD_TIMES=1` GPU timestamp ölçümü) gerekir.

### Neden max? Neden toplama değil?

CPU ve GPU paralel çalışıyor. Kare süresini en yavaş olan belirler. Logda CPU hazırlığı ~6 ms, kare ~70 ms, GPU %100. Yani şu an darboğaz GPU.

### Önceki formülün hatası

Önceki formül `T = T_base + D·t_draw + F·t_flush + W·t_wrap` şeklindeydi. F ve W, D ile orantılı olduğu için logdaki eğim (5.4 ms / 1000 draw) zaten flush ve wrap maliyetini içeriyordu. Bunları ayrıca eklemek aynı maliyeti iki kez saymaktı. Katsayılar ancak **her seferinde tek değişken değiştirilen** testlerle birbirinden ayrılabilir.

---

## 4. Test Kuralları

1. **Her testte sadece bir ayar değişir.** Geri kalan her şey sabit kalır.
2. **Aynı yer, aynı yön.** Aynı kayıttan gir. Dış mekânda karakteri sabit bırak, kamerayı aynı yöne çevir.
3. **Isınma:** Girişten sonra 20 sn bekle (doku akışı otursun), ardından 60 sn sabit dur.
4. **FPS kilidi testi bozmasın:** Test süresince `options.ini` içinde `frame_rate = 60` olmalı. 30'da kilitliyken 33.3 ms altı ölçülemez, sonuç kesilir.
5. **Frame generation kapalı:** `settings.ini` içinde `frame_generation = off`.
6. **Logu her testten sonra kopyala.** `play.log` her açılışta silinip yeniden yazılır:

```powershell
Copy-Item "$env:LOCALAPPDATA\CNF-Larp\logs\play.log" "$env:LOCALAPPDATA\CNF-Larp\logs\test-A1.log"
```

### Temel (baseline) ayarlar

`series-s-port.cmd`:

```bat
set LARP_SKIP_SHADOW_MESH=far
set LARP_MESH_EMUL_RING_MB=160
set LARP_UPSCALER_SCALE=0.667
set LARP_RESOLUTION=1280x720
```

`options.ini`: `frame_rate = 60`, `resolution = 1280x720`
`settings.ini`: `frame_generation = off`

---

## 5. Testler

| Test | Değişen tek ayar | Koşu 1 | Koşu 2 | Bulunan katsayı |
|---|---|---|---|---|
| A | `LARP_MESH_EMUL_RING_MB` | 160 | 384 | c_w (wrap maliyeti) |
| B | `LARP_SKIP_SHADOW_MESH` | far | 1 | c_d + c_f/B (draw başına maliyet) |
| C | `LARP_RESOLUTION` (+ `options.ini` resolution) | 1280x720 | 1664x936 | b (piksel maliyeti) |

Log dosyası adları: `test-A1.log`, `test-A2.log`, `test-B1.log`, `test-B2.log`, `test-C1.log`, `test-C2.log`.

---

## 6. Logdan Sayıları Çıkarmak

Her log için şu komutu çalıştır (dosya adını değiştir):

```powershell
$log = "$env:LOCALAPPDATA\CNF-Larp\logs\test-A1.log"
$frames = Select-String -Path $log -Pattern '([\d.]+) fps, ([\d.]+) ms/frame.*?(\d+) draws/frame' |
    Select-Object -Skip 4 | ForEach-Object {
        [pscustomobject]@{ Ms = [double]$_.Matches[0].Groups[2].Value; Draws = [int]$_.Matches[0].Groups[3].Value }
    }
$rings = Select-String -Path $log -Pattern 'window (\d+) draws / (\d+) flushes = [\d.]+, (\d+) wraps' |
    Select-Object -Skip 4 | ForEach-Object {
        [pscustomobject]@{ Draws = [int]$_.Matches[0].Groups[1].Value; Flushes = [int]$_.Matches[0].Groups[2].Value; Wraps = [int]$_.Matches[0].Groups[3].Value }
    }
$ms = ($frames | Measure-Object Ms -Average).Average
$d = ($frames | Measure-Object Draws -Average).Average
$wd = ($rings | Measure-Object Wraps -Sum).Sum / ($rings | Measure-Object Draws -Sum).Sum
$fd = ($rings | Measure-Object Flushes -Sum).Sum / ($rings | Measure-Object Draws -Sum).Sum
"T = {0:N1} ms | D = {1:N0} | W/kare = {2:N0} | F/kare = {3:N0} | B = {4:N1}" -f $ms, $d, ($wd * $d), ($fd * $d), (1 / $fd)
```

İlk 4 ölçüm (ısınma) atlanır. Çıktı:

```
T = 71.5 ms | D = 10.065 | W/kare = 600 | F/kare = 1.380 | B = 7.3
```

---

## 7. Katsayıların Hesabı

### Test A → c_w (wrap maliyeti)

D aynı kalır, sadece W değişir:

$$c_w = \frac{T_{A1} - T_{A2}}{W_{A1} - W_{A2}}$$

*Örnek:* T 71.5 → 66.0 ms, W 600 → 250 /kare ise c_w = 5.5 / 350 ≈ 0.016 ms ≈ 16 µs / wrap.

### Test B → draw başına maliyet

Ring ve çözünürlük aynı, D değişir. Önce wrap katkısını çıkar:

$$k_d = c_d + \frac{c_f}{B} = \frac{(T_{B1} - T_{B2}) - c_w (W_{B1} - W_{B2})}{D_{B1} - D_{B2}}$$

### Test C → b (piksel maliyeti)

D aynı, P değişir. P = iç genişlik × iç yükseklik (çıkış × `UPSCALER_SCALE`):

- 1280x720 × 0.667 → 854 × 480 ≈ 0.41 MP
- 1664x936 × 0.667 → 1110 × 624 ≈ 0.69 MP

$$b = \frac{T_{C2} - T_{C1}}{P_{C2} - P_{C1}}$$

### Sabit maliyet a

Herhangi bir koşudan:

$$a = T - b \cdot P - D \cdot k_d - W \cdot c_w$$

---

## 8. Karar: Hangi Çözüm Ne Kazandırır?

Katsayılar bulununca 10.000 draw'luk bir dış mekân karesi için her terimin payını hesapla:

| Terim | Payı | Payı büyükse yapılacak |
|---|---|---|
| W · c_w | Wrap maliyeti | **Kod:** slice rezervini gerçek yazım tavanına indir. Hedef W ≈ 0 |
| D · k_d (birleşik draw + flush + barrier) | Draw hattı maliyeti | **Ayar + Kod:** gölge mesh atlama, memo, compaction ile D'yi düşür; flush/barrier ayırmak için ek ölçüm (`F/D` veya GPU timestamp) yap |
| b · P | Piksel maliyeti | **Ayar:** çözünürlük / FSR modu (Test C'de D, F, W, H'nin sabit kaldığını doğrula) |
| a | Sabit | Ayarla çok az değişir |

**Hedef:** Sabit 30 FPS için T_GPU ≤ 33.3 ms, yani

$$a + b \cdot P + D \cdot \left(c_d + \frac{c_f}{B}\right) + W \cdot c_w \le 33.3\ \text{ms}$$

Her olası düzeltmenin kazancını kod yazmadan önce bu eşitsizlikten hesapla. En büyük terimden başla. Bir değişiklik yaptıktan sonra aynı testi tekrarla ve tahmin edilen ile ölçülen kazancı karşılaştır. Fark büyükse model eksik demektir; yeni değişkeni bul ve formüle ekle.

---

## 9. Kontrol Listesi

- [ ] Baseline ayarlarını uygula (`frame_rate = 60`, `frame_generation = off`)
- [ ] Test A1 (ring 160) → `test-A1.log`
- [ ] Test A2 (ring 384) → `test-A2.log`
- [ ] Test B1 (shadow far) → `test-B1.log`
- [ ] Test B2 (shadow 1) → `test-B2.log`
- [ ] Test C1 (720p) → `test-C1.log`
- [ ] Test C2 (936p) → `test-C2.log`
- [ ] Bölüm 6'daki komutla her logun T, D, W, F, B değerlerini çıkar
- [ ] Bölüm 7 ile a, b, c_w, k_d katsayılarını hesapla
- [ ] Bölüm 8 tablosuyla en büyük terimi bul ve çözümü seç
- [ ] Oyun için `frame_rate = 30` değerini geri koy
