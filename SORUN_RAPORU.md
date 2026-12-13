# Performans ve Mod Sorun Raporu (13.12.2026)

Kaynak log: `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\logs\play.log.err`

## 1. Tespit Edilen Performans Sorunları

### A. Sahne Girişinde 2621 ms (2.6 sn) PSO / Pipeline Donması
- **Zaman:** `15:34:05` (oyuna / sahneye ilk giriş anı)
- **Belirti:**
  - `longest 2621.0 ms`, `99th percentile 1535.0 ms`
  - `722.0 ms/frame` (`637.2 ms preparing`)
  - `776` draw eksik host pipeline nedeniyle düştü, `2890 indirect executions`
- **Sebep:** Sahne ilk açılırken henüz derlenmemiş / önbelleğe alınmamış pipeline (PSO) sayısı yüksek olduğu için CPU hazırlık süresi 637 ms'ye fırlıyor ve 2.6 saniyelik anlık donma oluşturuyor.
- **Sonraki Durum:** Pipeline'lar dolduktan sonra (`15:34:34` itibarıyla) oyun içi `longest` **60.3 ms**, `99th` **58.7 ms** (~17 FPS %1 düşük) seviyesine iniyor.

### B. `mesh-emul ring` Sık Wrap Olması (`tight=true`)
- **Belirti:** `wraps=183080` (`vertex=159323`, `index=23826`), `avg 6.2 draws/flush`, her 65k draw penceresinde ~5600–6600 wrap.
- **Sebep:** `LARP_MESH_EMU_TIGHT_RESERVE=1` aktif olduğu için ring buffer sık dolup başa sarıyor ve ek flush/barrier yükü üretiyor.

## 2. Önerilen Çözümler
1. **`precompile.cmd` çalıştırılması:** Eksik PSO'ların oyun dışında önceden derlenerek sahne girişindeki 2621 ms'lik donmanın önlenmesi.
2. **`LARP_MESH_EMU_TIGHT_RESERVE=0` denenmesi:** `series-s-port.cmd` içinde kapatılarak `mesh-emul ring` wrap ve barrier sayısının azaltılması.

## 3. Türkçe Mod (`vicerpf_mods`) Durumu
- `C:\Users\Ozan BALCI\AppData\Local\CNF-Larp\mods\vicerpf_mods.log` kaydında `1 rebuilt files under ...\mods\rpf -> \data.rpf` ve `loader notification: registered` görünüyor.
- `vicerpf_mods.dll` yalnızca `victory-image-` adını beklediği için güncellenmiş sürümü `CNF-Larp\mods\` içine yerleştirildi.
