# Pascal Mimarisi (GTX 1080 Ti) Üzerinde `ms` Atışı ve FPS Çakılması: Matematiksel Tez

**Tarih:** 15 Aralık 2026  
**Kapsam:** Vice-Pascal uyumluluk katmanında gözlenen iki farklı performans bozulmasının — **(1) sürekli FPS çakılması** ve **(2) anlık `ms` atışları (frame-time spikes)** — bilgisayar bilimi ve kuyruk teorisi temelli matematiksel formülasyonu.  
**Ampirik Temel:** `play.log` (15 Aralık 2026, 33 dakikalık oturum; `dstorage(...)`, `per_frame(...)`, `reasons(...)`, `hitch:` ve DXGI VRAM sayaçları).

---

## 1. Temel Tanımlar: Kare Süresi, `ms` Atışı ve FPS Çakılması

Bir $k$. karenin iki `Present()` çağrısı arasındaki toplam süresi:

$$T_{\text{frame}}(k) = T_{\text{steady}}(k) + T_{\text{impulse}}(k)$$

- **$T_{\text{steady}}(k)$ (Sürekli / Kararlı Hal Süresi):** Normal akışta her karede tekrarlanan çizim ve senkronizasyon maliyeti (`33.3 – 55.0 ms`).
- **$T_{\text{impulse}}(k)$ (Dürtü / `ms` Atışı):** Bölge geçişi veya kaynak patlaması anında tek kareye binen ayrık gecikme (`150 – 1,346 ms`).

Anlık kare hızı:

$$\text{FPS}_{\text{inst}}(k) = \frac{1000}{T_{\text{frame}}(k)}$$

$W_{\text{sec}}$ zaman penceresindeki (örn. 1 saniye) ortalama FPS ise tek bir `ms` atışından doğrusal değil **harmonik** olarak etkilenir:

$$\text{FPS}_{\text{avg}} = \frac{1000 \cdot N}{\sum_{k=1}^{N} T_{\text{steady}}(k) + \sum_{k=1}^{N} T_{\text{impulse}}(k)}$$

**Sayısal Örnek (`play.log:4371`):**
Normalde $T_{\text{steady}} = 40\text{ ms}$ (`25 FPS`) giderken tek bir $T_{\text{impulse}} = 1,306\text{ ms}$ atışı geldiğinde:
- O karenin süresi $T_{\text{frame}} = 1,345.9\text{ ms}$ olur.
- Anlık FPS `25`'ten **`0.74 FPS`**'e çakılır.
- Son 1 dakikanın **%0.1 düşük (0.1% low)** metriği doğrudan bu tekil tepeye kilitlenir (`1–2 FPS`).

---

## 2. Sürekli FPS Çakılması Modeli ($T_{\text{steady}}$)

30 FPS kilitli ($T_{\text{cap}} = 33.33\text{ ms}$) bir oturumda FPS'in yoğun dış mekanlarda `18–22 FPS` (`45–55 ms`) bandına düşmesi aşağıdaki üst sınır denklemine bağlıdır:

$$T_{\text{steady}} = \max\!\Big(T_{\text{CPU,steady}},\; T_{\text{GPU,steady}},\; T_{\text{cap}}\Big)$$

GTX 1080 Ti (Pascal) donanımsal `DispatchMesh` desteklemediği için $T_{\text{GPU,steady}}$ piksel sayısından ($b \approx 0\text{ ms/MP}$) ziyade **senkronizasyon terimleriyle** büyür:

$$T_{\text{GPU,steady}} = T_{\text{work}}(D_{\text{frame}}) + F_{\text{frame}} \cdot \bar{\tau}_{\text{flush}} + H_{\text{frame}} \cdot \bar{\tau}_{\text{barrier}}$$

Burada toplam flush sayısı $F_{\text{frame}}$ iki bileşene ayrılır:

$$F_{\text{frame}} = W_{\text{frame}} + F_{\text{nonwrap}}$$

1. **Ring Wrap Terimi ($W_{\text{frame}}$):** Indirect draw'larda kör rezervasyon ($\bar{r} \approx 4.11\text{ MB}$, indirect payı `%81.8`) nedeniyle çift bankalı halkada ($R_v = 0.5 \cdot \eta \cdot R = 326.4\text{ MB}$):
   $$W_{\text{frame}} \approx \frac{D_{\text{frame}} \cdot \bar{r}}{0.5 \cdot \eta \cdot R}$$
2. **Wrap Dışı Yapısal Terim ($F_{\text{nonwrap}}$):**
   $$F_{\text{nonwrap}} = F_{\text{list}} + F_{\text{draw}} + F_{\text{disp}} + F_{\text{rtv}} + F_{\text{max}} + \underbrace{F_{\text{ps}} + F_{\text{heap}} + F_{\text{fixed}}}_{= \, 0 \text{ (optimize edildi)}}$$

**Ölçülen Gerçek Değerler (`play.log:4639–4641`):**
- $D_{\text{frame}} = 5,479$ draw/kare
- $F_{\text{frame}} = 92.8$ flush/kare ($W_{\text{frame}} = 58.2$, $F_{\text{nonwrap}} = 34.7$)
- $H_{\text{frame}} = 671$ barrier/kare ($H / F = 7.23$)

**Sonuç (FPS Çakılma Koşulu):**  
Kamera yoğun bir şehir/bitki örtüsü alanına döndüğünde $D_{\text{frame}}$ `5,500 → 10,000+` seviyesine çıkınca $W_{\text{frame}}$ ve $H_{\text{frame}}$ orantılı olarak artar; $T_{\text{GPU,steady}} > 33.33\text{ ms}$ olduğu anda FPS doğrusal olmayan biçimde `30 → 18 FPS` bandına iner.

---

## 3. Anlık `ms` Atışı Modeli ($T_{\text{impulse}}$)

Kareler arası ani `ms` atışları dört ayrık ceza teriminin toplamıdır:

$$T_{\text{impulse}}(k) = \Delta T_{\text{dstorage}}(k) + \Delta T_{\text{tex}}(k) + \Delta T_{\text{WDDM}}(k) + \Delta T_{\text{PSO}}(k)$$

Kararlı konfigürasyonumuzda (`R=768 MB`, `stream_budget=2400`, `ASYNC_PSO=1`, `MAX_RESIDENT_PSOS=0`, `STAGING=128 MB`, `PIN_BG=1`) telemetriyle üç terim sıfırlanmış veya bastırılmıştır:
- $\Delta T_{\text{WDDM}} = 0\text{ ms}$ (VRAM `8.46 / 9.79 GB`, `shared = 1.35 GB` sabit)
- $\Delta T_{\text{PSO}} = 0\text{ ms}$ (`0 pipelines made on a waiting title thread`)
- $\Delta T_{\text{tex}} \approx 0.4 – 14.1\text{ ms}$ (`tex_send` normal akışta ihmal edilebilir)

Baskın kalan tek terim **DirectStorage (`dstorage`) CPU sıkıştırma açma kuyruğudur**:

$$\Delta T_{\text{dstorage}}(k) = \max\!\left(0,\; T_{\text{wait,max}}(k) - \tau_{\text{slack}}\right)$$

$P$ adet izole arka plan çekirdeğinde ($P = 16$, çekirdek `16–31`) aynı anda gelen $N$ adet `zlib/BCPack` işi için (Graham liste çizelgeleme alt sınırı):

$$T_{\text{wait,max}}(k) \ge \max\!\left(\frac{1}{P}\sum_{j=1}^{N} S_j,\; \max_{1 \le j \le N} S_j\right)$$

**Ampirik Doğrulama (`play.log`, 15 Aralık 2026):**

| Olay | $T_{\text{frame}}$ | $\Delta T_{\text{dstorage}}$ (`wait_max`) | `other` | Açıklama Oranı |
|---|---:|---:|---:|---:|
| `08:57:41` | `602.7 ms` | `538.1 ms` | `566.4 ms` | **%95.0** |
| `08:57:48` | `1,345.9 ms` | `1,236.1 ms` | `1,309.2 ms` | **%94.4** |
| `08:58:04` | `704.4 ms` | `592.6 ms` | `671.0 ms` | **%88.3** |
| `08:58:30` | `416.1 ms` | `432.2 ms` | `409.4 ms` | **%100.0** |

---

## 4. Hissedilen Takılma (Jitter) ve Kuyruk Metrikleri

Oyuncunun "akıcı / takılıyor" algısını ortalama FPS değil, ardışık kareler arası **sapma (jitter)** ve **kuyruk yüzdelikleri** belirler:

$$J = \frac{1}{N-1}\sum_{k=2}^{N} \big|T_{\text{frame}}(k) - T_{\text{frame}}(k-1)\big|$$

- $T_{\text{impulse}} = 0$ iken $J \approx 2–5\text{ ms}$ (akıcı 25–30 FPS).
- Tek bir $T_{\text{impulse}} = 1,236\text{ ms}$ atışı geldiğinde o adımdaki sıçrama $|T_k - T_{k-1}| \approx 1,200\text{ ms}$ olur; göz bunu anlık donma olarak algılar.

---

## 5. Tez Sonucu: Pascal'da Neyi Çözdük, Nerede Fiziksel Sınıra Dayandık?

1. **Çözülenler (Sıfırlanan Terimler):**
   - $F_{\text{ps}} = F_{\text{heap}} = F_{\text{fixed}} = 0$
   - $\Delta T_{\text{PSO}} = 0$, $\Delta T_{\text{WDDM}} = 0$, `dstorage refused = 0`
   - Batch boyutu `5.8 → 59.0` draw/flush (**10.2× artış**), bariyer yükü `%88+` azaldı.
2. **Fiziksel Donanım Sınırları (Pascal GP102):**
   - **Sürekli FPS Tavanı:** Donanımsal `DispatchMesh` olmadığı için kare başına `58.2` wrap + `34.7` yapısal non-wrap flush (`671` barrier/kare) kaçınılmaz taban oluşturur.
   - **Anlık `ms` Atışları:** Donanımsal `BCPack/zlib` açıcı olmadığı için bölge geçişinde `461` dosyalık (`11.4 CPU-sn`) patlamalar $P = 16$ çekirdekte bile `400–1,236 ms` bekleme üretir; `BCPack` disk önbelleği (`store.rs`) doldukça aynı bölgelerde bu terim sıfıra yaklaşır.
