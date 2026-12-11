# Post-mortem: Dört Günlük Karakter Gövdesi Kaybı (2026-12-07 → 2026-12-11)

Durum: **KAPANDI.** v2.10 (`624FDCEC`, commit `7cdee3d`), saha doğrulaması E54
(legacy koşu temiz: gövdeler + dokular; default-toggle koşusu gövdeleri çizdi,
yeni-altyapı yüzey bozulmaları ayrı strike S21 olarak deftere girdi).
Bu dosya olayın değil, **sürecin** hesabıdır: nerede hata yaptık, neyi doğru
yaptık, baştan olsaydı doğru yol neydi. WAR-ROOM E45–E55 bu olayın ledger'ıdır.

## Olayın tek cümlelik özeti

v1.8'in #433'ü `USER_ZERO = 0x10a` sabitini ekledi; bu kod, v1.7'den beri
mesh-emul'ün ring kapasitesi olarak okuduğu `USER_MESH_MAX_VERTS = 0x10A` ile
**aynı koddu**. `draw.rs host_word`, `USER_ZERO` dalını max_verts dalından
**önce** test ediyordu: mesh-emul compute shader'ı "kapasitem ne?" diye
soruyor, **0** alıyordu. Her grup `cap=0` hesapladı, hiçbir vertex/index
export edilmedi, ExecuteIndirect **0 primitive**'le submit edildi. Draw
koşuyor ve sayılıyordu (census `drawn` büyüyor, B=C=0, refusal yok) ama ekranda
hiçbir şey rasterize olmuyordu. Sadece mesh-emul geometrisi (karakter gövdeleri)
etkilendi; dünya/saç mesh olmadığı için çizilmeye devam etti → "uçan saç +
dokulu dünya + gövdesiz karakterler" paterni.

## Hatalarımız (maliyet sırasıyla)

1. **Birinci günün bisect'ine güvenmemek (en büyük maliyet).** Aynı oturumda
   ölçtük: v1.3/v1.7 = gövdeler VAR, v1.8/v2.1 = YOK. Sınır tam olarak v1.8'di
   (#433). Bisect **haklıydı ve sonuna kadar haklı kaldı.** Biz sınırı bulup
   orada mekanizma aramak yerine başka yerlerde suçlu aradık (S12 view-heap,
   S17 min-clamp, dispatch-drop, multipass...). Kural olmalı: *bisect sınırı
   = olay yeri; kazı orada başlar, başka yerde değil.*
2. **#433'ü yarım kapatmak (v2.7 / S20).** `user_zero_wanted`'ı gate'ledik —
   yani #433'ün **çeviri** yarısını (program o satırı istemesin). Ama aynı
   sabitin **okuma** yarısı (`host_word`'deki dal sırası) açık kaldı. Bir
   workaround'ı gate'lerken sabitin geçtiği **her** yeri (çeviri + runtime)
   grep'lememiz gerekirdi. 30 saniyelik bir `0x10A` grep'i dört günü bitirirdi.
3. **Sabit tablosu çakışma taraması yapmamak.** Yeni bir root-constant kodu
   eklenirken mevcut kodlarla çakışma kontrolü yoktu. `shader.rs`'te
   `USER_ZERO = 0x10a` ile `USER_MESH_MAX_VERTS = 0x10A` yan yana duruyordu;
   ikisini aynı ekranda görmek yeterdi.
4. **Yanlış-teori savrulmaları.** S19 retain-revert ("misaligned attributes"
   teorisi yanlıştı; v1.7 retain'liydi ve İYİYDİ), S12 view-heap kırpma,
   S17 min-clamp, v2.1 dispatch-drop, multipass... Her biri birer fix/coşku
   turu yaktı. Ortak kök: *mekanizma kanıtı olmadan fix atmak.* Kural:
   *mekanizmasız fix yok; fix'siz GO yok.*
5. **Kötü oracle seçimi.** Gün batımı/su üstü beat'i (S18 washed) oracle olarak
   kullanıldı; ekran görüntüsü tek duyuydu ve beat'in kendisi yanıltıcıydı.
   Doğrusu sonradan bulundu: sabit beat (polisler) + log sayaçları (census) +
   cache forensics + precompile compiled/cached sayıları.
6. **Cache tiyatrosu.** E40 purge ve v2.5.1 version bump'ı, cache'i
   anlamadan "eski cache suçlu" varsayımıyla yapıldı. İki katmanlı yapı
   (PSO-blob vs içerik-adresli DXIL) ancak geç çözüldü (E45). Kural:
   *cache'i suçlamadan önce anahtarın neyle kurulduğunu oku; compiled/cached
   sayıları oracle'dır.*
7. **"Çeviri bayt-aynı" ≡ "davranış aynı" karışıklığı.** Legacy çeviri
   v1.7/v2.8/v2.9 arasında bayt-aynıydı ama runtime `host_word` değeri
   farklıydı — davranış farklıydı. Çeviri diff'i tek başına davranış kanıtı
   değildir; runtime değer çözümü yolun parçasıdır.
8. **Aşırı söz / erken GO.** Birkaç kez "bu sefer kesin" dendi, mekanizma
   kanıtı yokken. Dört gün umut-yorgunluğu (ADHD + anksiyete) yaşayan sahibi
   en çok bu iniş-çıkış yordu. Kural: *hipotez ile doğrulanmış arasındaki
   fark cümlede görünür olacak.*
9. **Alt-ajan kapsam/doğrulama hatası.** qwen4-max ajanı kayıt yolunu
   (alloc/ExecuteIndirect/CS offset) diff'ledi ama **runtime değer çözümünü**
   (host_word) atladı; E52 "katil benim S19'um" narratifini üretti ve narratif
   saha doğrulaması olmadan benimsendi (ertesi koşu çürüttü). Kural: *ajan
   iddiası, sahaya çıkmadan narratif olmaz.*

## Doğru yaptıklarımız (bunlar olmasaydı dört gün değil, dört hafta sürerdi)

1. **Aynı oturum bisect'i + rollback exe disiplini.** `series-s-v*.cmd`
   launcher'ları ve `larp-v*.exe` yedekleri: her koşul geri alınabilir,
   karşılaştırılabilir kaldı. Hiçbir zaman geri dönülemez duruma düşmedik.
2. **Oynanabilir yedek hep cepte.** v1.7/v1.3 her an oynanabilirdi; sahibin
   oyunla bağı hiç kopmadı. Fix kovalarken kullanıcıyı oyunsuz bırakmadık.
3. **Nesnel oracle'lar.** mesh-drop census (v2.8) dispatch-drop'u çürüttü;
   cache blob forensics (`Barycentrics` string taraması: 18.931 blob'da sıfır)
   çeviri-teorilerini çürüttü; legacy precompile `compiled 0` sonucu boşa
   bir saha koşusunu **engelledi**. Ölçerler konuşunca kör turlar bitti.
4. **WAR-ROOM ledger'ı (E1–E54).** Her koşu, her çürütme, her SHA kayıtlı.
   Kümülatif bilgi ancak böyle mümkün oldu; çürütülen teoriler tekrar
   hortlamadı.
5. **Push yok / local commit / exe yedekleri.** Sözler tutuldu; topluluk
   yarım build görmedi.
6. **Son avın doğru kapsanması.** "Çeviri temiz, kayıp KOŞAN yolda" dedikten
   sonra ajanı **runtime değer çözümüne** odakladık; flash model (ucuz) +
   sahibi okuyarak doğruladı → tek satır fix. Turbo sadece bir kez, bilinçli.
7. **Minimal fix disiplini.** `if kind == USER_ZERO && !compute` — #433'ün
   pixel niyetini ve S4 crash-fix'ini korudu; çeviriye dokunmadığı için
   precompile bile gerekmedi.

## Doğru yol (baştan olsaydı)

1. **Gün 1:** aynı oturum bisect'i → sınır v1.7→v1.8. (Bunu yaptık ✓)
2. **Gün 1:** sınırın diff'i: `git diff v1.7 v1.8` → tek geometri dokunuşu
   #433 / `USER_ZERO`.
3. **Gün 1:** yeni sabitin **tüm** kullanımlarını grep'le: `0x10A` →
   `USER_MESH_MAX_VERTS` çakışması + `host_word` dal sırası → mekanizma.
4. **Gün 1-2:** tek satır fix + census oracle + **tek** saha koşusu (polisler).
   Toplam: ~1 gün, 2-3 koşu. Dört gün / 14 build yerine.

Aradaki farkın adı: *sınırı bulunca orada durup mekanizma aramak* yerine
*sınırı şüpheyle karşılayıp başka yerlerde aramak* + *ölçersiz GO'lar*.

## Kabul edilen kurallar (bundan sonra)

- **Bisect sınırı = olay yeri.** Kazı orada başlar; sınır çürütülmeden
  başka şüpheliye geçilmez.
- **Mekanizmasız fix yok; oracle'sız GO yok.** "Umarım" cümlede görünür olur,
  "kanıt" ayrı yazılır.
- **Oracle hiyerarşisi:** log sayaçları > cache forensics > precompile
  compiled/cached > sabit-beat tek-kelime hüküm > ekran görüntüsü.
- **Workaround gate'lenir/taşınırsa:** sabitin/bayrağın geçtiği her yer
  grep'lenir (çeviri + runtime).
- **Amaçsız görünen guard silinmez;** belgelenir ve test edilir (S19 dersi).
- **Cache suçlanmadan önce anahtar okunur;** compiled/cached sayıları oracle.
- **Yeni root-constant = çakışma taraması** (sabit tablosu tek ekranda).
- **Alt-ajan:** runtime kapsamı verilir; iddiası sahaya çıkmadan narratif
  olmaz; pahalı model sadece tek seferlik ağır kazıya.
- **"Çeviri aynı" ≠ "davranış aynı".** Runtime değer çözümü yolun parçası.

## Kanıt indeksi

- Sınır ölçümü: E47/E48 (v1.3/v1.7 VAR, v1.8/v2.1 YOK, aynı oturum).
- #433 girişi: `24fed89` (v1.8). S20 gate: `91fac0c` (v2.7). S19: `919d91e`
  (v2.6) + revert `8efd873` (v2.9). Census: `7f88954` (v2.8). Fix: `7cdee3d`
  (v2.10, SHA `624FDCEC`). Ledger kapanışı: E54/E55.
- Mekanizma: `shader.rs:201` (`USER_ZERO = 0x10a`) vs `shader.rs:213`
  (`USER_MESH_MAX_VERTS = 0x10A`); `draw.rs:2974` (fix öncesi dal sırası).
- Saha: `play.log` census satırları (drawn büyür, B=C=0), caps satırı
  (`barycentrics=false emulates_mesh=true`), E54 ekranları (legacy temiz,
  default-toggle bozuk → S21).
