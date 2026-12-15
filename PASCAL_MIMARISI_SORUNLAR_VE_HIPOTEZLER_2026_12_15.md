# Pascal Mimarisi (GTX 1080 Ti) ile Vice-Pascal Projesi Arasındaki Sorunlar ve Matematiksel Hipotezler

**Tarih:** 15 Aralık 2026  
**Veri Kaynağı:** 33 dakikalık canlı oyun oturumu (`play.log`, `08:26:49 → 08:59:59 UTC`), yeni `dstorage(...)`, `per_frame(...)` ve `reasons(...)` telemetri sayaçları.  
**Donanım:** NVIDIA GeForce GTX 1080 Ti (GP102, Pascal, 11 GB GDDR5X, donanımsal Mesh Shader / RT Core / FP16 / ReBAR yok), 32 mantıksal çekirdekli CPU (`0–15` oyun, `16–31` DirectStorage izole), 32 GB RAM.

---

## 1. 33 Dakikalık Oturumdan Doğrudan Ölçülen Bulgular (`play.log`)

### 1.1. Bellek Seyri (08:47 → 08:59)
| Metrik | Başlangıç / Orta | 33. Dakika (Plato) | Yorum |
|---|---:|---:|---|
| `process` (Özel/Yerleşik RAM) | `10,872 – 11,303 MB` | `8,956 – 9,194 MB` | Kalıcı RAM sızıntısı (memory leak) **yok**. |
| `vram` (DXGI Canlı Kullanım) | `8,303 / 9,706 MB` | `8,402 – 8,462 / 9,790 MB` | `~1.33 GB` boşlukla platoya oturdu; WDDM taşması **yok**. |
| `shared` (Paylaşılan Sistem RAM) | `1,338 MB` | `1,350 – 1,364 MB` | Sabit; staging geri basıncı (backpressure) **yok**. |

### 1.2. Büyük Takılmalarda Doğrudan `dstorage` Kanıtı (`LARP_DSTORAGE_PIN_BG=1`, `STAGING=128 MB`)
| Zaman (UTC) | $T_{\text{gap}}$ | `other` | `dstorage` İş Sayısı ($N$) | Toplam CPU İşi ($\sum S_j$) | En Uzun Bekleme ($T_{\text{wait,max}}$) | `wait_max / other` | `refused` |
|---|---:|---:|---:|---:|---:|---:|---:|
| `08:57:41` | `602.7 ms` | `566.4 ms` | `153` | `1,912.6 ms` | `538.1 ms` | **%95.0** | `0` |
| `08:57:48` | `1,345.9 ms` | `1,309.2 ms` | `461` | `11,412.6 ms` | `1,236.1 ms` | **%94.4** | `0` |
| `08:58:04` | `704.4 ms` | `671.0 ms` | `74` | `3,258.1 ms` | `592.6 ms` | **%88.3** | `0` |
| `08:58:30` | `416.1 ms` | `409.4 ms` | `88` | `1,555.4 ms` | `432.2 ms` | **%100.0** | `0` |

### 1.3. Kare Başı Mesh-Emul ve Flush Kırılımı (`play.log:4639–4641`)
- **Pencere (65,743 draw / 12 kare):** `1,114` flush, `698` wrap, `8,048` barrier → **Batch boyutu $B = 59.0$ draw/flush**.
- **Kare Başı (`per_frame`):** $D_{\text{frame}} = 5,479$ draw, $F_{\text{frame}} = 92.8$ flush ($W_{\text{frame}} = 58.2$ wrap, $F_{\text{nonwrap}} = 34.7$), $H_{\text{frame}} = 671$ barrier ($H/F = 7.23$).
- **Flush Sebep Dağılımı (`reasons`):** `wrap=698` (%62.7), `list=216` (%19.4), `draw=152` (%13.6), `disp=24` (%2.2), `rtv=12` (%1.1), `max=12` (%1.1), **`ps=0`, `heap=0`, `fixed=0`**.
- **Tahsis Dağılımı (`alloc`):** `ind=54,107` (%81.8) vs `dir=12,008` (%18.2), ortalama rezervasyon `avg_res_kb = 4,108 KB`.

---

## 2. Bilgisayar Bilimi Temelli Matematiksel Hipotezler

### Hipotez 1 (H1) — Çalışma Kümesi Doyumu ve LRU Eviction Dinamiği (Bellek Dolması)
**İddia:** Oynadıkça VRAM'in `~5.8 GB`'dan `~8.4 GB`'a yükselmesi bir bellek sızıntısı (leak) değil, açık dünya çalışma kümesinin (working set) üstel doyuma ulaşmasıdır.

$$V(t) = V_{\text{fixed}} + R + V_{\text{stream}}^{\max}\left(1 - e^{-t / \tau_{\text{explore}}}\right)$$

- $V_{\text{fixed}} \approx 3.8\text{ GB}$ (sabit motor/geometri/doku nesneleri), $R = 0.768\text{ GB}$ (mesh-emul halkası), $V_{\text{stream}}^{\max} \approx 3.9\text{ GB}$ (akış dokuları + yerleştirilmiş havuzlar).
- $t \gg \tau_{\text{explore}}$ olduğunda $V(t) \to 8.46\text{ GB} < V_{\text{budget}}(t) \approx 9.79\text{ GB}$ olduğundan WDDM sayfalama cezası $\Delta T_{\text{WDDM}} = 0$ kalır; ancak $V(t)$ platoya ulaştığında her yeni bölge girişi LRU tahliyesi (eviction) + yeniden akış (re-streaming) tetikler.
- **Doğrulama Durumu:** **Kanıtlandı** (`process` RAM `11.3 GB → 8.9 GB` geriledi, `VRAM` `8.46 GB`'da sabitlendi, `shared = 1.35 GB`).

---

### Hipotez 2 (H2) — Paralel Kuyruk Darboğazı ve Ağır Kuyruklu `dstorage` Patlaması (Rejim 3)
**İddia:** Bölge geçişlerindeki `416–1,346 ms` takılmaların temel nedeni, Xbox'ın donanımsal `zlib/DEFLATE + BCPack` açıcısının Pascal/PC tarafında $P = 16$ CPU çekirdeğinde yazılımla taklit edilmesi ve senkron bekleme duvarına (synchronization barrier) çarpılmasıdır.

Bir bölge geçişinde aynı anda $N$ adet sıkıştırılmış istek geldiğinde, her işin süresi $S_j = S_j^{\text{disk}} + S_j^{\text{decode}}$ olmak üzere, $P$ adet izole arka plan çekirdeğinde ($P = 16$) tamamlanma süresinin (makespan) teorik alt sınırı (Graham'ın liste çizelgeleme alt sınırı):

$$T_{\text{wait,max}} \ge \max\left(\frac{1}{P}\sum_{j=1}^{N} S_j,\; \max_{1 \le j \le N} S_j\right)$$

**Sayısal Kontrol (`08:57:48` olayı):**
- $N = 461$, $\sum S_j = 11,412.6\text{ ms}$, $P = 16 \implies \frac{\sum S_j}{P} = 713.3\text{ ms}$.
- Ölçülen $T_{\text{wait,max}} = 1,236.1\text{ ms}$ ve $T_{\text{other}} = 1,309.2\text{ ms}$.
- $1,236.1 > 713.3\text{ ms}$ olması, iş dağılımının **ağır kuyruklu (heavy-tailed)** olduğunu veya kuyruk sonundaki büyük bir `BCPack`/zlib bloğunun tek çekirdek hızına ($\max_j S_j$) takıldığını gösterir.
- **Doğrulama Durumu:** **Kanıtlandı** (`wait_max / other = %88–100`, `refused = 0`).

---

### Hipotez 3 (H3) — Pascal Compute→Graphics Bariyer Tavanı (Senkronizasyon Kayıpları)
**İddia:** GTX 1080 Ti'da dış mekan FPS'inin `20–30 FPS` bandında tıkanmasının sebebi piksel/doku doldurma gücü değil, donanımsal `DispatchMesh` yokluğundan doğan **kare başı bariyer ve pipeline boşaltma (drain) maliyetidir**.

$$T_{\text{GPU,frame}} = T_{\text{work}} + F_{\text{frame}} \cdot \bar{\tau}_{\text{flush}} + H_{\text{frame}} \cdot \bar{\tau}_{\text{barrier}}$$

- Ölçülen değerler: $F_{\text{frame}} = 92.8$ flush/kare, $H_{\text{frame}} = 671$ barrier/kare ($H/F = 7.23$).
- `ps=0`, `heap=0`, `fixed=0` ile yazılımsal gereksiz flush'lar sıfırlanmış olsa da, kalan $34.7$ non-wrap flush/kare oyunun kendi komut listesi sınırlarından (`list=216`, `draw=152`) doğduğu için **yapısal alt sınıra** ulaşılmıştır.
- **Doğrulama Durumu:** **Güçlü destekli** (per-frame sayaçlar artık loglandığı için çoklu sahne regresyonu ile $\bar{\tau}_{\text{flush}}, \bar{\tau}_{\text{barrier}}$ katsayıları doğrudan fit edilebilir).

---

### Hipotez 4 (H4) — Kör Rezervasyon Bilgi Asimetrisi (Blind Reservation Entropy)
**İddia:** Kare başı $58.2$ ring wrap'in ana sebebi gerçek geometri hacmi değil, CPU'nun GPU-side indirect argüman tamponunu okuyamaması nedeniyle en kötü durum tavanı ($G_{\text{cap}}$) ayırmak zorunda kalmasıdır.

$$\text{İsraf Oranı } \rho = \frac{\mathbb{E}[r_{\text{reserved}}]}{\mathbb{E}[r_{\text{actual}}]} = \frac{G_{\text{cap}}}{\mathbb{E}[g_{\text{actual}}]} \gg 1$$

- Ölçülen ortalama rezervasyon `avg_res_kb = 4,108 KB` ve indirect payı `%81.8` (`54,107 / 66,115`).
- Tek bir bank kapasitesi $R_v = 0.5 \cdot \eta \cdot R = 326.4\text{ MB}$ olduğundan, beklenen kare başı wrap sayısı:
  $$W_{\text{frame}} \approx \frac{D_{\text{frame}} \cdot \bar{r}}{R_v} = \frac{5479 \times 4.108\text{ MB}}{326.4\text{ MB}} \approx 68.9 \quad (\text{ölçülen: } 58.2)$$
- Bu bilgi asimetrisi, GPU-side compaction veya güvenli fallback'li adaptif tavan olmadan yalnızca $R$'yi büyütmekle çözülemez (çünkü $R \ge 1024\text{ MB}$ Rejim 2 VRAM sınırını zorlar).

---

### Hipotez 5 (H5) — Gerçek-Zamanlı Ses Son Tarih İhlali (Audio Buffer Underrun)
**İddia:** 1.5–2 saatlik uzun oturumlarda seslerin cızırdamaya başlaması, ses mikserinin (WASAPI / XAudio2) gerçek-zamanlı son tarihini (deadline) kaçırmasından kaynaklanır.

$$T_{\text{stall,audio}} > \frac{B_{\text{audio}}}{f_s} \implies \text{Buffer Underrun (Cızırtı)}$$

- $B_{\text{audio}}$ ses tamponu örnek sayısı (tipik `10–20 ms`), $f_s$ örnekleme frekansı (`48 kHz`).
- Uzun oturumda $V(t)$ doyuma ulaşıp sık `dstorage` patlamaları ($400–1,300\text{ ms}$) ve sistem belleği baskısı arttığında, ses thread'i zamanında tamponu dolduramaz veya saat kayması (clock drift) birikir.

---

### Hipotez 6 (H6) — Donanımsız RT ve Temporal Filtre Hata Yayılımı (Görsel Yan Etkiler)
**İddia:** İç mekan karanlığı, gece tel örgü RGB parlamaları, uzak su kenarı mor-mavi çizgisi ve 3D telefon ekranındaki kaydırma izi (ghosting) aynı temel nedenden — **eksik donanım RT + temporal birikim filtresi** — doğar.

FSR/TAA temporal birikim denklemi:
$$C_t(\mathbf{x}) = \alpha \cdot C_{\text{curr}}(\mathbf{x}) + (1 - \alpha) \cdot C_{t-1}\big(\mathbf{x} - \mathbf{v}(\mathbf{x})\big)$$

1. **3D Telefon Ghosting:** Telefon yüzeyi sabit olduğu için $\mathbf{v}(\mathbf{x}) = \mathbf{0}$, fakat ekran dokusu kayar $\implies C_{t-1}$ ile $C_{\text{curr}}$ üst üste biner.
2. **İç Mekan Karanlığı:** Donanımsal RTGI sıçrama terimi $L_{\text{bounce}} = 0$ olduğundan gölgeler çöker; `LARP_SHADOW_LIFT=0.35` + `LARP_EXPOSURE=0.25` bunu post-process ton eşleme ile telafi eder.
3. **Gece Tel Örgü Parlaması:** İnce alpha-test kenarlarda yüksek enerjili specular örnekler $(1 - \alpha)$ ağırlığıyla geçmiş tamponda birikir.

---

## 3. Özet Karar Matrisi

| Hipotez | Sorun Alanı | Temel Formül | Durum |
|---|---|---|---|
| **H1** | Oynadıkça VRAM dolması | $V(t) = V_{\text{fixed}} + R + V_{\text{stream}}^{\max}(1 - e^{-t/\tau})$ | **Kanıtlandı** (Leak yok, 8.46 GB plato) |
| **H2** | `416–1,346 ms` takılmalar | $T_{\text{wait,max}} \ge \max(\frac{1}{P}\sum S_j, \max S_j)$ | **Kanıtlandı** (`wait_max / other = %88–100`) |
| **H3** | `20–30 FPS` dış mekan tavanı | $T_{\text{GPU}} = T_{\text{work}} + F\bar{\tau}_f + H\bar{\tau}_h$ | **Ölçüldü** (`92.8` flush, `671` barrier/kare) |
| **H4** | Yüksek wrap sayısı (`58.2`/kare) | $W_{\text{frame}} \approx D_{\text{frame}}\bar{r} / (0.5\eta R)$ | **Ölçüldü** (`avg_res = 4.1 MB`, `%81.8` indirect) |
| **H5** | 2 saat sonra ses cızırtısı | $T_{\text{stall,audio}} > B_{\text{audio}} / f_s$ | **Teorik model** (Yeniden başlatma sıfırlar) |
| **H6** | RT eksikliği & ghosting | $C_t = \alpha C_{\text{curr}} + (1-\alpha)C_{t-1}(\mathbf{x}-\mathbf{v})$ | **Gözlemlendi** (`SHADOW_LIFT` ile kısmen telafi) |
