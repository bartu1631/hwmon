# hwmon

Ekranın sol üst köşesinde CPU, GPU ve RAM kullanımını gösteren, ~4 MB RAM harcayan küçük bir Windows overlay'i. Rust ile, doğrudan Win32 API üzerine yazıldı.

```
CPU 27% 58°C   GPU 9% 48°C 1450 RPM   RAM 10.4/16 GB
```

- Her saniye güncellenir; her zaman üstte durur, tıklamalar içinden geçer, taskbar'da düğmesi yoktur.
- Kenarlıksız ve "tam ekran iyileştirmeli" oyunların üstünde görünür. Gerçek exclusive tam ekranda görünmez (bunun tek yolu oyuna kod enjekte etmek, o da anti-cheat riski demek).

## Kısayollar

| Tuş | İşlev |
|---|---|
| Ctrl+Alt+Home | Gizle / göster (gizliyken sensör okumaz) |
| Ctrl+Alt+End | Kapat |

## Değerler nereden geliyor

| Değer | Kaynak |
|---|---|
| CPU % | `GetSystemTimes` |
| RAM | `GlobalMemoryStatusEx` |
| GPU % | PDH sayacı `\GPU Engine(*engtype_3D)\Utilization Percentage` |
| GPU °C, fan RPM | `D3DKMTQueryAdapterInfo` (Task Manager'ın kaynağı, WDDM 2.4+ sürücü). Fan hızını bildirmeyen kartlarda RPM gösterilmez; `0 RPM` fanların durduğu anlamına gelir (düşük sıcaklıkta sıfır RPM modu) |
| CPU °C | AMD Zen (Ryzen): Tctl. Intel: paket sıcaklığı (TjMax − DTS). İkisi de [PawnIO](https://pawnio.eu) sürücüsü üzerinden |

## Gereksinimler

- Windows 10 (1703 ve üstü) veya 11, x64. Ek bir runtime (Visual C++ Redistributable vb.) gerekmez. Windows 7/8 desteklenmez.
- CPU sıcaklığı için: kurulu [PawnIO](https://pawnio.eu) sürücüsü ve AMD Ryzen (Zen 1–5) ya da Intel işlemci. PawnIO yönetici izni istediği için program yönetici olarak çalışır. PawnIO yoksa ya da işlemci Zen öncesi bir AMD ise CPU sıcaklığı gösterilmez, geri kalanı çalışır.

## Derleme

```powershell
cargo build --release
```

Çıktı: `target\release\hwmon.exe`. Release build yönetici izni isteyen bir manifest içerir; debug build istemez (`cargo test` UAC sormadan çalışsın diye).

## Kurulum (oturum açılışında otomatik başlatma)

`hwmon.exe`'yi `install.ps1` ile aynı klasöre koyup yönetici PowerShell'de:

```powershell
.\install.ps1
```

Exe `C:\Program Files\hwmon` içine kopyalanır ve Görev Zamanlayıcı'ya UAC sormadan, yönetici izniyle başlatan bir görev eklenir. Güncellemek için tekrar çalıştırın.

Kaldırma:

```powershell
Unregister-ScheduledTask hwmon -Confirm:$false; Remove-Item "$env:ProgramFiles\hwmon" -Recurse -Force
```

## Lisans

Kod: [MIT](LICENSE).

`assets/AMDFamily17.bin` ve `assets/IntelMSR.bin`, [PawnIO.Modules](https://github.com/namazso/PawnIO.Modules) 0.2.12 sürümünden alınmış imzalı modüllerdir ve LGPL-2.1 lisanslıdır; bkz. [assets/PawnIO-Modules-LICENSE.txt](assets/PawnIO-Modules-LICENSE.txt).
