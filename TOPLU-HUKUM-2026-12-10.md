# TOPLU HÜKÜM — 10 Aralık 2026, iki ajan + saha kanıtı
## "Pascal dönüşümünde nerede kritik hata yaptık ve bozulanı nasıl çalıştırırız?"

### 0. Tek paragraf hüküm
Dokular kartta resident, view'lar sağlam, çizim çağrıları çalışıyor; kayıp
**çeviri (translation) katmanında**: mesh-emülasyonu geometriyi doğru üretiyor
ama öznitelik enterpolasyonunu düşürüyor. İki birleşik mekanizma:
(1) `barycentrics=false` olduğunda emit yolunun native-interp fallback'i YOK
→ SV_Barycentrics sabit 1/3, Eval::Weights p0-dışı sabit 0 → üçgen başına
sabit UV/renk (düz degrade, siluet foliage, pürüzsüz kafalar);
(2) mesh-emul export eşleştirmesi semantic değil satır-tabanlı → per-primitive
export'lar düşüyor, unpack VS primleri sıfırla dolduruyor.
Menüler klasik VS/PS olduğu için sağlam — gözlenen her şeyi tek elde açıklıyor.
View-heap kırpması (606.782) gerçek ama **inaktif**: iki saha logunda da
"a title slot past its end" warn'ı yok (yazımlar eşik altında) ve null SRV
siyah okurdu, düz renk değil.

### 1. Ajan bulguları (imza → mekanizma → kanıt)
| Gözlem | Mekanizma | Kanıt (bizim ağaç) |
|---|---|---|
| Düz degrade dünya, siluet bitkiler, sağlam menü | mesh-emul öznitelik kaybı | lower.rs:14292-94 (export drop), mesh_vs.rs:97-108 (sıfır doldurma), 84-95 (interp tahmini); semantic eşleşme yok |
| Pürüzsüz kafalar, soluk cutscene | barycentrics çöküşü | lower.rs:3959-61 (SV_Barycentrics=1/3), 12607-12611 (Weights=0), 12679 (corner-0 fallback'siz attributeAtVertex) |
| v2.2'de beat-siyahı | dolaylı çizim drop'u (listeler aç kaldı) | draw.rs:7140-7147 sessiz drop; v2.2 logunda 32 indirect/frame; v2.3'te 0 |
| Washed/blur payı | mip'lerin kaba seviyede kalması (ikincil aday) | texevents.rs:1628-1651, texlevels.rs:43-56 (S0 koşusu ayıracak) |
| ELENDİ | sampler çevirisi, 32-bit indeks, TAA, texheap bütçesi, PSO reddi, NOT_FILLED yarışı | sampler.rs:30-71 sadık; loglarda 0 refusal/0 drop |

### 2. Özeleştiri — kritik hatalarımız
**H1 (kampanya, ben): yanlış cephe seçimi.** 2.5 saat view-heap kırpmasını
kovaladım; oysa imza (siyah değil DÜZ RENK) en baştan interpolasyon
diyordu. Defterde S12-2 olarak duran yayınlanmış fix yolunu (nomesh patch)
önce ben küçümsedim. Ders: görsel imzayı mekanizmayla eşleştirmeden kod
değiştirme; ekosistemde yayınlanmış fix'i önce dene.
**H2 (fork): mesh-emul hikâyesinin yarısını hiç kurmadık.** Pascal/mesh-emul
dönüşümümüz `barycentrics=false` kapısını açtı ama emit tarafına
`set_no_barycentrics` + native-interp fallback'ini KOYMADI (patch'te
3059-3065, 3228-3241, 9310-9317). Yani emülasyon katmanımız geometriyi
getirdi, gölgelemeyi yarım bıraktı. Bu "bozduğumuz şey" değil, **yarım
bıraktığımız şey** — ve eksik parça arşivde duruyor.
**H3 (fork): semantic eşleşme eksik.** `find_mesh_output`/prim-ring hiç
port edilmedi → UV/normal üçgen başına sabit. H2 ile aynı patch ailesi.
**H4 (ben, v2.2): doz hatası.** Bölge çeyrekleme listeleri aç bıraktı →
indirect drop → beat-siyahı. Geri alındı (v2.3). Ders: dinamik bölge
boyutu indirect draw hayatta kalmasına coupled; tek değişken kuralı burada
da geçerliydi, ben iki şeyi birden (title_end + bölge) değiştirdim.
**H5 (ben): ölçümsüz hipotez turu.** nullviews census'ı (debug seviyesi)
sahada hiç okunmadı; LARP_LOG kapısı vardı, kullanmadım. S0 koşusu bu
dersin ürünü.
**Bozuk OLMAYANlar (koruma listesi):** v2.3 tabanı (görünür dünya), S4
crash fix'i (v2.1), no-RT shader replace kümesi, 1M kapak yerleşimi
(upstream'le aynı, inaktif), eski cache scope'ları, paket yedekleri.

### 3. Bozulanı çalıştırma planı (sıralı, her adım doğrulamalı)
**S0 (hazır, koşu bekliyor):** `series-s-diagbuild.cmd` → dünyada 2-3 dk →
log'da 3 census satırı: null census / lacking-levels / highest title slot.
Hüküm: ikisi ~0 + highest<606782 ⇒ H2+H3 kesin; lacking-levels yüksek ⇒
mip yolu önce; highest ≥ eşik ⇒ S3 öne alınır.
**S1+S2 bundle (tek commit ailesi, env-toggle'lı, TEK precompile ~26 dk):**
- S1: `set_no_barycentrics`/`no_barycentrics` (emit) + host wiring +
  lower.rs native-interp fallback + corner-0 (patch hunks 7469-8007,
  9310-9317; ~40 satır çekirdek). Toggle: emit hash bitine girer.
- S2: semantic matching (`find_mesh_output`, `psv_input_interps`,
  `OutputSource::Prim` + prim-ring; patch emit/mesh_emu.rs ~693 satır).
  Toggle: LARP_MESH_SEMANTIC=0/1.
- Doğrulama: F9 refusals=0 + dünya dokusu + kafa/cutscene karşılaştırması;
  toggle A/B ile nedensellik sahada ayrılır.
**S3 (koşullu):** view-heap compaction/remap — yalnız S0 kırpmayı aktif
gösterirse (vkd3d-proton emsali: 1M kapağı evrensel, iki-heap rebase
imkânsız).
**Rollback her adımda:** v2.3 exe + eski scope'lar diskte; toggle'lar kapalı
= v2.3 davranışı.

### 4. Sözleşme
- Tek commit = tek strike; toggle'lı; hash bitli; EXE_MATCH kanıtlı.
- Push yok; eski cache'ler silinmez.
- Görsel imza → mekanizma eşleşmesi olmadan kod değişimi yok.
- Ölçüm önce: census/sayı satırı okunmadan hüküm yazılmaz.
