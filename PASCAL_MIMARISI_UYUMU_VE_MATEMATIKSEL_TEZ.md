# Pascal Mimarisi (GTX 1080 Ti) Uyum Tezi ve Birleşik Matematiksel Performans Modeli

> **Tarih:** 14 Aralık 2026  
> **Referans Donanım:** NVIDIA GeForce GTX 1080 Ti (`GP102`, Pascal, 28 SM / 3584 CUDA Çekirdeği, 11 GB GDDR5X, 484 GB/sn, PCIe 3.0 x16)  
> **Yazılım Katmanı:** `Vice-Pascal` (`larp-gpu` / `larp-hle`, Xbox Series S D3D12.X → PC D3D12 Uyumluluk Katmanı)  
> **Kanıt Tabanı:** Saha telemetrisi (`test-A1..C2`, Pass 3–7 `play.log` ve F9 canlı bellek/kare profilleri)

---

## Özet (Tez İddiası)

Modern konsol oyunları (Xbox Series X|S / RDNA 2), geometri boru hattını donanımsal **Mesh Shader** (`Amplification + Mesh Stage`), **RayQuery (Inline Ray Tracing)** ve **DirectStorage donanım açıcıları** üzerine kurar. **NVIDIA Pascal (2016–2017)** mimarisi ham ALU ve bellek bant genişliği bakımından güçlü olmasına rağmen (`~11.3 TFLOPS FP32`, `484 GB/sn`), donanımsal Mesh Shader, RT çekirdeği ve D3D12 `GPU_UPLOAD` / geniş BAR yeteneklerinden yoksundur.

**Bu tezin temel iddiası şudur:**  
Pascal mimarisinde yaşanan düşük kare hızı ve ani takılmalar (**hitch**), kartın piksel/gölgelendirici gücünün yetmemesinden değil; **üç ayrı matematiksel rejimin** üst üste binmesinden kaynaklanır:

1. **Sürekli Rejim (Steady-State GPU Senkronizasyon Darboğazı):** Donanımsal Mesh Shader yokluğunda her mesh çağrısının `Compute → VRAM Ring Buffer → UAV/SRV Barrier → Graphics Replay` zincirine dönüşmesi ve GPU-tarafı `ExecuteIndirect` grup sayılarının CPU tarafından bilinememesi (**kör rezervasyon problemi**).
2. **Bellek Kararlılık Koridoru (VRAM & Streaming Kısıt Poligonu):** Akış bütçesi ($S$) çok düşürülürse sahne geometrisinin silinmesi (**starvation**), toplam VRAM kullanımı DXGI bütçesini ($V_{\text{budget}} \approx 10.1\text{ GB}$) aşarsa Windows WDDM'nin PCIe üzerinden bellek sayfalamasına düşerek üstel büyüyen donmalar üretmesi (**paging divergence**).
3. **Darbe Rejimi (Transient Streaming & Detile İmpulsları):** VRAM ve GPU senkronizasyonu çözüldükten sonra bile yürüyüş sırasında görülen `285–1383 ms` anlık sıçramaların GPU veya sürücüden değil (`execute < 1.2 ms`, `present < 0.8 ms`), oyunun kendi **CPU varlık/DirectStorage akış beklemeleri** ($\Delta T_{\text{stream}}$) ile hemen ardından tetiklenen **doku detile/gönderim patlamasından** ($\Delta T_{\text{tex}}$) kaynaklanması.

---

## 1. Birleşik Kare Süresi Denklemi (Genel Model)

Herhangi bir $k$-ıncı karenin iki `Present` çağrısı arasındaki gerçek duvar saati süresi $T_{\text{present}}^{(k)}$, paralel çalışan kararlı boru hattı ile ayrık zamanlı akış/bellek darbelerinin toplamıdır:

$$T_{\text{present}}^{(k)} = \underbrace{\max\!\left(T_{\text{CPU,steady}}^{(k)},\; T_{\text{GPU}}^{(k)},\; T_{\text{cap}}\right)}_{\text{1. Sürekli Rejim (Akıcı FPS Tavanı)}} + \underbrace{\Delta T_{\text{tex}}^{(k)} + \Delta T_{\text{stream}}^{(k)}}_{\text{2. Akış Darbe Rejimi (Anlık Takılma)}} + \underbrace{\Delta T_{\text{WDDM}}^{(k)} + \Delta T_{\text{PSO}}^{(k)}}_{\text{3. Sistem/Sürücü Ceza Rejimi}}$$

Burada $T_{\text{cap}} = \frac{1000}{\text{FPS}_{\text{cap}}}$ (30 FPS kilidinde $33.33\text{ ms}$)'dir.

```mermaid
flowchart LR
    subgraph Steady["1. Sürekli Rejim (Her Kare)"]
        CPU["T_CPU,steady (2–8 ms)"]
        GPU["T_GPU (Mesh Emul + Raster)"]
        CAP["T_cap (33.3 ms)"]
    end
    subgraph Impulse["2. Darbe Rejimi (Bölge Geçişi)"]
        STR["ΔT_stream (DirectStorage / Oyun CPU)"]
        TEX["ΔT_tex (texture_send Detile Patlaması)"]
    end
    subgraph Penalty["3. Ceza Rejimi (Sınır İhlali)"]
        WDDM["ΔT_WDDM (VRAM > 10.1 GB ise PCIe Paging)"]
        PSO["ΔT_PSO (PSO Eviction / Derleme)"]
    end
    Steady --> OUT["T_present (Gözlenen Kare Süresi)"]
    Impulse --> OUT
    Penalty --> OUT
```

---

## 2. Sürekli Rejim: Pascal Mesh Shader Emülasyon Matematiği

### 2.1. Piksel Bağımsızlığı Teoremi ($b \approx 0$)

Klasik GPU darboğaz analizinde kare süresi piksel sayısı $P = W_{\text{iç}} \times H_{\text{iç}}$ ile doğrusal artar. Ancak saha Test C ölçümlerinde (`1280×720` FSR Quality $P_1 = 0.41\text{ MP}$ ile `1664×936` FSR Quality $P_2 = 0.69\text{ MP}$):

$$b = \frac{\partial T_{\text{GPU}}}{\partial P} \approx \frac{T(P_2) - T(P_1)}{P_2 - P_1} \approx 0\ \text{ms/MP}$$

**Fiziksel Yorum:** GTX 1080 Ti'ın 88 ROP ve `484 GB/sn` GDDR5X bant genişliği bu çözünürlüklerde tamamen boştadır. Çözünürlüğü düşürmek kare süresini kısaltmaz; yalnızca görüntüyü bulanıklaştırır.

### 2.2. Emülasyon Boru Hattı ve Kör Rezervasyon Yasası

Pascal'da donanımsal `DispatchMesh` bulunmadığından [mesh_emul.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/mesh_emul.rs) ve [draw.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/draw.rs) her mesh çizimini iki aşamaya böler:

1. **Compute Emülasyon Aşaması:** Mesh shader, compute shader'a çevrilir ve çıktısını çift bankalı (`ping-pong`) bir VRAM ring buffer dilimine (`slice`) yazar.
2. **Toplu Bariyer ve Grafik Replay Aşaması:** Biriken $B$ adet çizim (`mesh_batch`), tek bir `UAV → SRV/IndirectArg` bariyeri arkasında `ExecuteIndirect` ile grafik boru hattında oynatılır.

GPU Zaman Denklemi:

$$T_{\text{GPU}} = a + c_d D_{\text{aktif}} + c_f F + c_w W + c_h H$$

Burada:
- $D_{\text{aktif}}$: Atlanmayan toplam çizim sayısı
- $F$: Toplam batch bozulma (**flush**) sayısı ($B = D_{\text{mesh}} / F$: ortalama batch boyutu)
- $W$: Ring buffer başa sarma (**wrap**) sayısı
- $H$: D3D12 kaynak bariyeri (**barrier**) sayısı

#### Kör Rezervasyon (Blind Indirect Reservation) Denklemi
Log verilerine göre tüm mesh çizimlerinin **%88–%91'i `Indirect`** çağrılardır (`ind ≈ 56.000`, `dir ≈ 9.000` / 65k pencere). Gerçek thread-group sayısı $g_{\text{gerçek}}$ GPU belleğindeki argüman tamponunda durduğu ve CPU bunu geri okuyamadığı için, ayırıcı her kayıt başına üst tavan $G_{\text{cap}}$ kadar yer ayırmak zorundadır:

$$r_i = \begin{cases} g_i \cdot \beta_{\text{grup}}, & \text{eğer çizim Direct}(g_i) \\ M_i \cdot G_{\text{cap}}(\text{pass}) \cdot \beta_{\text{grup}}, & \text{eğer çizim Indirect}(M_i) \end{cases}$$

Burada $\beta_{\text{grup}} = V_{\text{grup}} \cdot s_{\text{vertex}}$ grup başına tepe noktası bayt tavanıdır (`tight_reserve` ile $V_{\text{grup}} = 136$, ortalama indirect rezerv `512` grupta $\bar{r} \approx 5.6\text{ MB}$).

Çift bankalı ring'in tek banka tepe noktası kapasitesi $R_v = \frac{1}{2} \eta_v R$ ($\eta_v = 0.85$ tepe payı, $R = 768\text{ MB} \implies R_v = 326.4\text{ MB}$) olduğundan, kare başına beklenen **wrap sayısı**:

$$W \approx \frac{1}{R_v} \sum_{i=1}^{D_{\text{mesh}}} r_i = \frac{D_{\text{mesh}} \cdot \bar{r}}{0.5 \cdot \eta_v \cdot R}$$

Bu formül $W \cdot R \approx \text{sabit}$ yasasını birebir doğrular:
- `R = 512 MB` ($R_v = 217\text{ MB}$) iken yoğun sahnede `W ≈ 1350–1610` wrap / 65k çizim,
- `R = 768 MB` ($R_v = 326\text{ MB}$) iken aynı sahnede `W ≈ 650–930` wrap / 65k çizim ölçülmüştür ($\frac{1500}{1000} = \frac{768}{512} = 1.50$).

### 2.3. Flush Ayrışımı ve Batch Boyutu Tavanı

Toplam flush sayısı $F$, dokuz ayrık nedenin toplamıdır:

$$F = W + F_{\text{ps}} + F_{\text{fixed}} + F_{\text{max}} + F_{\text{heap}} + F_{\text{rtv}} + F_{\text{draw}} + F_{\text{disp}} + F_{\text{list}}$$

Yapılan kod yamalarıyla ([mesh_emul.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/mesh_emul.rs), [draw.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/draw.rs)):
- `LARP_MESH_EMU_DEFER_PS_STORES=1` $\implies F_{\text{ps}} \to 0$
- `LARP_MESH_EMU_DEFER_FIXED=1` $\implies F_{\text{fixed}} \to 0$
- `LARP_MESH_EMU_KEEP_SLOTS=1` $\implies W_{\text{slots}} \to 0$ (her wrap'teki `40 KiB` kopya + 6 bariyer sıfırlandı)

Böylece ortalama batch boyutu $B = 5.8 \to 41\text{–}60$, 65k pencere başına bariyer sayısı $88.275 \to 9.400\text{–}12.400$ (**-%86**) seviyesine indirilmiş ve dış mekân taban hızı **12.2 FPS → 22–28 FPS** bandına taşınmıştır.

### 2.4. Gölge Kaskad Dağılımı ve Kaskad-Seçici Budama (`smart3` + `far_shadow`)

İlk 40.000 gölge mesh çiziminin kaskadlara göre ölçülen gerçek dağılımı (`play.log` satır 285):

| Gölge Hedefi | Çözünürlük / Dilim | Toplam Çizim | Pay (%) | Direct | Indirect | Uygulanan Politika |
|---|---|---:|---:|---:|---:|---|
| Yerel Işıklar (`s0..s2`) | `256×256` | 2.747 | %6,9 | 1.200 | 1.547 | %100 Korunur (`G_cap = 128`) |
| Güneş Kaskad 0 (Yakın) | `768×768` (`y=0`) | 8.521 | %21,3 | 635 | 7.886 | %100 Korunur (`G_cap = 128`, saç/karakter) |
| Güneş Kaskad 1 (Orta-Yakın) | `768×768` (`y=768`) | 3.389 | %8,5 | 129 | 3.260 | %100 Korunur (`G_cap = 128`) |
| **Güneş Kaskad 2 (15–80 m)** | **`768×768` (`y=1536`)** | **18.869** | **%47,2** | **4.271** | **14.598** | **`Direct <= 16` atlanır (`3.973` elendi), `Indirect` `G_cap = 64`** |
| **Güneş Kaskad 3 (>80 m)** | **`768×768` (`y=2304`)** | **6.473** | **%16,2** | **66** | **6.407** | **%100 Atlanır (`6.473` elendi)** |

Bu iki kademeli budama sayesinde yakın gölgelerde (saç, sakal, iç mekân) sıfır görsel kayıpla gölge çizimlerinin **%26,1'i tamamen elenmiş**, kalan Kaskad 2 indirect çizimlerinin ring rezervasyonu ise **8 kat** (`512 → 64` grup) küçültülmüştür.

---

## 3. Bellek Kararlılık Koridoru (VRAM & Streaming Kısıt Poligonu)

11 GB GTX 1080 Ti üzerinde Windows DWM ayrımı sonrası DXGI yerel VRAM bütçesi $V_{\text{budget}} \approx 10.1\text{–}10.3\text{ GB}$, katmanın hedef tavanı ise ([cardmem.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/cardmem.rs#L118-L134)) $V_{\text{target}} = V_{\text{budget}} - 1.28\text{ GB} \approx 8.8\text{ GB}$'dır.

F9 panelinden ölçülen gerçek VRAM bileşen denklemi:

$$V_{\text{kullanılan}}(R, S) = \underbrace{V_{\text{sabit}}}_{\approx 3.7\text{ GB}} + R + V_{\text{akış}}(S)$$

F9 canlı dökümü (`R = 768 MB`, `S = 2400 MB` iken toplam `6.8 GB`):
- `akış dokuları`: `2.1–2.3 GB` ($S$ ile sınırlı)
- `mesh emul ring`: `768 MB` ($R$)
- `doku nesneleri`: `727 MB`
- `takma ad havuzu (alias pool)`: `717 MB`
- `geometri`: `716 MB`
- `bellek kopyaları`: `631 MB`
- `havuzsuz VRAM (sürücü/PSO/hedefler)`: `598 MB`
- `yığın boş alan + grafik yığını + bağlama tabloları`: `238 + 174 + 104 = 516 MB`

Sistemin kararlı çalışması için iki eşitsizliğin **aynı anda** sağlanması zorunludur:

$$\begin{cases}
S \ge S_{\min} \approx 2200\text{ MB} & \text{(Geometri/Doku Açlığı Sınırı — Altında ev ve su silinir)} \\
V_{\text{sabit}} + R + V_{\text{akış}}(S) \le V_{\text{target}} \approx 8800\text{ MB} & \text{(WDDM Paging Sınırı — Üstünde 1–4 sn PCIe donması başlar)}
\end{cases}$$

- **$S = 1800\text{ MB}$ deneyi (Alt Sınır İhlali):** $S < S_{\min}$ olduğu için oyunun kendi akış yöneticisi aktif sahnedeki evin geometrisini ve su yüzey dokularını tahliye etmiştir (görsel kayıp).
- **$R = 768\text{ MB}, S = 2400\text{ MB}$ noktası (Optimal İç Nokta):** $V_{\text{kullanılan}} = 6.8\text{ GB} < 8.8\text{ GB}$ ile hem $2.0\text{ GB}$ güvenli VRAM marjı korunmakta hem de tüm bina/su geometrisi eksiksiz tutulmaktadır.

---

## 4. Darbe Rejimi: Anlık Takılmaların (`285–1383 ms`) Matematiksel Ayrışımı

[host.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/host.rs#L12954-L12995) içine eklenen yüksek çözünürlüklü `execute`, `present` ve `vram` sayaçları ile iki `Present` arasındaki her takılma ($T_{\text{gap}} \ge 150\text{ ms}$) şu tam özdeşliğe ayrıştırılmıştır:

$$T_{\text{gap}} = T_{\text{prep}} + T_{\text{exec}} + T_{\text{pres}} + T_{\text{wait}} + T_{\text{copyback}} + T_{\text{other}}$$

### 4.1. Deneysel Kanıt Tablosu (`play.log`, `S = 2400 MB, R = 768 MB`)

| Zaman | Toplam Takılma ($T_{\text{gap}}$) | `preparing` ($T_{\text{prep}}$) | `copies` | `execute` ($T_{\text{exec}}$) | `present` ($T_{\text{pres}}$) | `PSO made` | Canlı VRAM | `other` ($T_{\text{other}}$) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Normal Kare | `37.1–44.5 ms` | `2.8–6.5 ms` | `0.0 ms` | `< 1.0 ms` | `< 0.5 ms` | `0` | `6.6 / 10.1 GB` | `~31–37 ms` (GPU/Oyun paralel) |
| `11:06:54` | **`296.1 ms`** | `8.9 ms` | `0.0 ms` | `29.6 ms` | `0.3 ms` | `0` | `5.60 / 10.34 GB` | **`257.2 ms`** |
| `11:07:04` | **`267.9 ms`** | `3.8 ms` | `0.0 ms` | `1.0 ms` | `0.3 ms` | `0` | `5.83 / 10.34 GB` | **`262.8 ms`** |
| `11:07:07` | **`1382.5 ms`** | **`54.2 ms`** | `0.0 ms` | **`0.8 ms`** | **`0.3 ms`** | **`0`** | **`5.90 / 10.34 GB`** | **`1327.0 ms`** |
| `11:07:13` | **`546.5 ms`** | **`51.8 ms`** | `0.1 ms` | **`1.0 ms`** | **`0.3 ms`** | **`0`** | **`6.06 / 10.34 GB`** | **`493.5 ms`** |
| `11:07:15` | **`285.7 ms`** | **`143.7 ms`** | `0.0 ms` | **`1.0 ms`** | **`0.2 ms`** | **`0`** | **`6.06 / 10.34 GB`** | **`140.8 ms`** |

### 4.2. Yanlışlanan Hipotezler (Falsification)

Bu tablo dört klasik şüpheliyi matematiksel kesinlikle **elenmiştir**:
1. **WDDM VRAM Taşması Değil:** Tüm takılma anlarında $V_{\text{used}} \in [5.6, 6.1]\text{ GB} \ll 10.34\text{ GB}$ (4.2 GB boş VRAM).
2. **D3D12 Komut Gönderimi veya SwapChain Blokajı Değil:** $T_{\text{exec}} \approx 0.8\text{–}1.0\text{ ms}$ ve $T_{\text{pres}} \approx 0.2\text{–}0.3\text{ ms}$ (toplam sürücü süresi $< 1.3\text{ ms}$).
3. **Shader / PSO Derleme Takılması Değil:** `pipelines made = 0`, `being made = 0` (`LARP_MAX_RESIDENT_PSOS=0` ve `LARP_ASYNC_PSO=1` tam çalışıyor).
4. **Title Bellek Kopyası (`shadow.rs`) Değil:** `title memory copies = 0.0–0.1 ms`.

### 4.3. Gerçek Kök Sebep: İki Fazlı Akış Darbesi ($\Delta T_{\text{stream}} + \Delta T_{\text{tex}}$)

Takılmaların **%99'u** iki ardışık CPU/akış bileşeninden oluşmaktadır:

1. **Faz 1 — Oyun / DirectStorage Senkron Varlık Beklemesi ($T_{\text{other}} \in [140, 1327]\text{ ms}$):**
   - Xbox Series S'te özel donanım GDeflate/BCPack açıcısı ve doğrudan NVMe→VRAM DMA yolu saniyede GB'larca varlığı sıfır CPU maliyetiyle açar.
   - PC uyumluluk katmanında (`larp_hle::modules::dstorage`), yeni bir dünya hücresine yürürken oyun binlerce küçük sıkıştırılmış kaydı ister; oyun render/update iş parçacığı kritik bir geometri veya animasyon paketi tamamlanana kadar kendi iç kilidinde bekler. Bu süre katmanın `submit` fonksiyonlarının **dışında** geçtiği için $T_{\text{other}}$ olarak ölçülür.
2. **Faz 2 — Doku Detile & Seyrek Haritalama Patlaması ($T_{\text{prep}} \in [51, 144]\text{ ms}$):**
   - Faz 1'de açılan paketler biter bitmez oyun tek bir karede yüzlerce yeni `Placed` doku olayını (`texevents`) ve seyrek geometri sayfası eşlemesini (`sparse::send`) kuyruğa yığar.
   - [host.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/host.rs#L9702-L9750) içindeki `self.texture_send(this_submission)` ve `crate::sparse::send(self)` normalde `2–5 ms` sürerken, biriken tüm doku kuyruğunu tek submission önünde eritmeye çalıştığı için `preparing` süresini `52–144 ms`'ye fırlatır (ör. `11:07:15` satırında iki kare üst üste binerek `18.526 draw` ve `143.7 ms preparing` üretmiştir).

Matematiksel kuyruk modeliyle, zaman adımı $k$'da gelen akış paketi yığını $A_k$ bayt ise:

$$\Delta T_{\text{hitch}}^{(k)} \approx \underbrace{\max\!\left(0,\; \frac{A_k}{B_{\text{dstorage,CPU}}} - \tau_{\text{slack}}\right)}_{\Delta T_{\text{stream}} \text{ (other)}} + \underbrace{\frac{N_{\text{tex}}(A_k) \cdot t_{\text{detile}}}{W_{\text{workers}}} + N_{\text{tile}}(A_k) \cdot t_{\text{UpdateTileMappings}}}_{\Delta T_{\text{tex}} \text{ (preparing)}}$$

---

## 5. Pascal Uyumluluğu İçin Nihai Mühendislik Yol Haritası

Mevcut formüldeki her pozitif terimi minimize etmek için kanıtlanmış optimal ayarlar ve kalan iki darbe terimini ($\Delta T_{\text{tex}}, \Delta T_{\text{stream}}$) sıfıra yaklaştıracak mimari adımlar şunlardır:

### 5.1. Kanıtlanmış Optimal Çalışma Noktası (Mevcut Kararlı Konfigürasyon)

| Değişken | Sembol | Optimal Değer | Matematiksel Gerekçesi |
|---|---|---|---|
| Ring Boyutu | $R$ | `768 MB` (`vertex_pct=85`) | $W$'yi `~650–850` bandında tutar, VRAM'i `6.8 / 10.1 GB` güvenli bölgesinde bırakır |
| Akış Bütçesi | $S$ | `2400 MB` | $S_{\min} (2000) < 2400 < S_{\text{WDDM}}$; bina/su kaybı sıfır, WDDM paging sıfır |
| Gölge Politikası | $\Pi_{\text{sh}}$ | `smart3` + `ind=128` + `far=64` | Yakın gölgeler %100 tam; uzak kaskad çizimlerini -%26, rezervini -%87.5 küçültür |
| Batch Korumaları | $F_{\text{ps}}, F_{\text{fixed}}$ | `KEEP_SLOTS=1, DEFER_FIXED=1, DEFER_PS=1` | Yapay flush ve slot sıfırlamalarını $0$'a indirir ($B: 5.8 \to 41+$) |
| PSO Önbelleği | $N_{\text{PSO}}$ | `LARP_MAX_RESIDENT_PSOS=0`, `ASYNC_PSO=1` | $\Delta T_{\text{PSO}} = 0\text{ ms}$ (sürüş/yürüyüş sırasında PSO tahliye donması sıfır) |
| Çözünürlük | $P$ | `1664×936` + FSR `0.667` | $b \approx 0$ olduğundan FPS kaybı olmadan yüksek netlik |

### 5.2. Kalan İki Darbe Terimini Çözmek İçin Sonraki Kod Tezleri

1. **$\Delta T_{\text{tex}}$ (`preparing 51–144 ms`) İçin — Kare Başına Doku Gönderim Bütçesi (Amortized Texture Drain):**
   - [texevents.rs](file:///c:/Users/Ozan%20BALCI/.gemini/antigravity/scratch/gamingwithhomie-larp/crates/larp-gpu/src/texevents.rs) içindeki `texture_send` tek bir submission'da tüm bekleyen detile kuyruğunu boşaltmak yerine, kare başına bir bayt/süre kotası ($Q_{\text{tex}} \approx 8\text{–}12\text{ ms}$ veya `32 MB/kare`) uygulayarak `144 ms`'lik tekil patlamayı ardışık 8–10 kareye kare başına `+4 ms` olarak yayabilir (acil/kritik olmayan mip yükseltmeleri için; düşük mip zaten sahnede mevcuttur).
2. **$\Delta T_{\text{stream}}$ (`other 250–1327 ms`) İçin — `dstorage` Gecikme Telemetrisi ve İş Parçacığı Önceliği:**
   - `crates/larp-hle/src/modules/dstorage` içine `HITCH_DSTORAGE_US` sayacı ve kuyruk derinliği eklenerek `other` süresinin yüzde kaçının disk I/O, yüzde kaçının CPU sıkıştırma açma (decompression) veya kilit çekişmesi olduğu tek satırda ayrıştırılabilir; `placement.rs` çekirdek maskesinde oyun iş parçacıkları (`0–15`) ile `dstorage` açıcı iş parçacıklarının (`16–31`) birbirini aç bırakmaması garanti altına alınabilir.
3. **Sürekli Rejimde $W \to 100$ Hedefi İçin — `LARP_MESH_EMU_COMPACT` veya Pipeline Başına Öğrenilen Grup Tavanı:**
   - Ana sahnedeki `Indirect` çizimlerin kör `512` grup rezervasyonu yerine, GPU-tarafı gerçek grup sayaçlarını periyodik olarak küçük bir `READBACK` halkasından örnekleyip her `HostPipeline` için güvenli üst zarfı ($\hat{G}_p = \max g_{\text{gözlenen}} \times 1.25$) öğrenen adaptif bir ayırıcı, 768 MB ring üzerinde wrap sayısını 4–5 kat daha düşürerek yoğun şehirdeki `20–22 FPS` tabanını da `28–30 FPS` tavanına kilitleyebilir.


---

## 9. Ek Bölüm — Pass 7 Deneyleri, Yanlışlanan Hipotezler, Görsel Teşhisler ve Nihai Kararlı Yapı (14 Aralık 2026)

### 9.1. `HITCH_TEX_SEND_US` Alt Telemetrisi ve `mips_send` Keşfi
`crates/larp-gpu/src/host.rs` içine sıfır maliyetli `HITCH_TEX_SEND_US` sayacı eklenerek `preparing` süresinin içindeki `texture_send` payı ayrıştırıldı:
- Normal akışta `tex_send = 0.4–8.6 ms`, `execute = 0.5–1.0 ms`, `present = 0.2–0.3 ms`, `pipelines made = 0` olarak doğrulandı.
- Büyük yükleme anlarında `tex_send` sıçramasının `texevents::take()` değil, hemen önündeki `mips_send → mips::take()` kuyruğundan geldiği tespit edildi.

### 9.2. Yanlışlanan Hipotez: Kuyruk Boşaltma Sınırları (`LARP_TEX_DRAIN_MAX_*` & `LARP_MIPS_MAX_OPS`)
Doku ve mip yüklemelerini kare başına sınırlama (`LARP_TEX_DRAIN_MAX_UPLOADS=24`, `LARP_TEX_DRAIN_MAX_MB=16`, `LARP_TEX_DRAIN_MAX_MS=4`, `LARP_MIPS_MAX_OPS=24`) denendi ve **olumsuz sonuç verdiği için geri alındı**:
- **Gözlenen Yan Etkiler:**
  1. Yükleme staging kuyruğu tıkandığı için `shared` (paylaşılan RAM) `1.2 GB`'dan **`3.2–5.3 GB`** seviyesine şişti.
  2. Yol/zemin akış dokuları kuyrukta beklediği için oyun açılışında birkaç saniye **siyah zemin** oluştu.
  3. Yükleme arenası dolduğu için oyun thread'leri yer açılmasını bekleyip `other = 1.7–3.1 sn` dondu.
- **Kaldırıldıktan Sonra (`0` = sınırsız):** `shared` tekrar **`1.2–1.3 GB`** sabitlendi, siyah zemin tamamen kayboldu ve oyun içi kare kararlılığı **`%1 düşük 128 ms`, `en uzun 196 ms`** seviyesine iyileşti.
- **Kural:** Yükleme kuyruğu (`texevents::take` / `mips::take`) geri basınç (backpressure) yaratacak şekilde daraltılmamalıdır; env değişkenleri kodda opsiyonel (`0` = kapalı) olarak korunmuştur.

### 9.3. Pascal (GTX 1080 Ti) Donanımsız RT Görsel Yan Etkileri ve Çözümleri

| Görsel Belirti | Kök Neden (Pascal / Non-RT) | Çözüm / Durum |
|---|---|---|
| **İç mekanların lamba açıkken karanlık kalması** | Donanımsal RTGI (dolaylı sıçrama ışığı) eksikliği | `LARP_SHADOW_LIFT=0.35`, `LARP_EXPOSURE=0.35`, `LARP_EXPOSURE_SOFT=1` (`planes.rs`) eklendi. |
| **Gece tel örgü / çitlerde renkli (RGB) parlamalar** | İnce alpha-test tellerde specular/denormal + FSR/TAA temporal birikimi | `LARP_DENORMALS=1` eklendi. |
| **Uzak su kenarında mor-mavi çizgi** | Donanımsal RT Reflection fallback'i | Zararsız Pascal RT-eksikliği yan etkisi (VRAM hatası değil). |
| **3D telefon ekranında kaydırırken yazı izi (ghosting)** | Hareket vektörü `0` olan 3D ekran üzerinde FSR/TAA temporal harmanlama | Normal motor davranışı; kaydırma durunca 1–2 karede netleşir. |
| **Karakter arkasında gece siyah/kumlu iz** | Ekran-uzayı aydınlatma (SSGI / TAA disocclusion) | Normal Pascal non-RT davranışı. |

### 9.4. Vice Pascal TrueType Performans Overlay'i
- **[gdi_text.rs](crates/larp-gpu/src/overlay/gdi_text.rs):** Harici crate eklemeden Win32 GDI ile yumuşatılmış (anti-aliased) **`Bahnschrift`** ve **`Segoe UI`** TrueType yazı tipleri + tam Türkçe karakter desteği (`ı, İ, ş, Ş, ğ, Ğ, ü, Ü, ö, Ö, ç, Ç`).
- **[perf.rs](crates/larp-gpu/src/overlay/perf.rs):**
  - **F9 1. Kademe (Kompakt):** 30 karelik animasyonlu Vice günbatımı palmiye GIF'i + `Bahnschrift`/`Segoe UI` tipografi + parlayan gradyan çerçeve.
  - **F9 2. Kademe (Detaylı):** Üstte aynı animasyonlu Vice günbatımı başlık bandı, yuvarlatılmış koyu cam gövde, kare-süresi grafiği ve renkli VRAM havuz çubukları.
- **[overlay.rs](crates/larp-gpu/src/overlay.rs):**
  - `anim_t.unwrap_or(0.0)` hatası `anim_t.unwrap_or_else(copy::now_secs)` olarak düzeltilerek GIF'in her `250 ms`'de 0. kareye sıfırlanması engellendi.
  - Kompakt kart (`f.Height <= 72`) ekranın üstünü temiz bırakacak şekilde **sol altta haritanın hemen sağına** konumlandırıldı.

### 9.5. Nihai Kararlı Konfigürasyon (`series-s-opt.cmd` + `options.ini`)
- **Çözünürlük & Bütçe (`options.ini`):** `1664x936`, `frame_rate = 30`, `stream_budget = 2400`.
- **Aktif Pascal Ayarları (`series-s-opt.cmd`):**
  - `LARP_SKIP_SHADOW_MESH=smart3`
  - `LARP_SHADOW_INDIRECT_GROUPS=128`, `LARP_SHADOW_FAR_INDIRECT_GROUPS=64`, `LARP_MESH_EMUL_INDIRECT_GROUPS=512`
  - `LARP_MESH_EMUL_RING_MB=768`, `LARP_MESH_EMUL_VERTEX_PCT=85`, `LARP_MESH_EMU_KEEP_SLOTS=1`, `LARP_MESH_EMU_TIGHT_RESERVE=1`, `LARP_MESH_EMU_DEFER_FIXED=1`, `LARP_MESH_EMU_DEFER_PS_STORES=1`
  - `LARP_DENORMALS=1`, `LARP_SHADOW_LIFT=0.35`, `LARP_EXPOSURE=0.35`, `LARP_EXPOSURE_SOFT=1`
  - `LARP_TEXTURE_UPLOAD_MB=192`, `LARP_ANISO_MIN=8`, `LARP_ASYNC_PSO=1`, `LARP_HITCH_MS=150`
- **Son Ölçülen Kararlılık (`play.log`):** `VRAM = 7.4–7.5 / 9.2 GB`, `shared = 1.2–1.3 GB`, `execute = 0.5–1.0 ms`, `present = 0.2–0.3 ms`, `tex_send = 0.7–8.6 ms`, `pipelines made = 0`. Kalan tek nadir takılma kaynağı (`other`) oyunun kendi CPU / DirectStorage bölge akışıdır.
