# Этап 8, фаза 1: анализ кода под любое железо (AMD / Intel / Nvidia)

Состояние на 2026-12-07, коммит `3b4bd5c` (конец этапа 7). Только анализ и план, кода нет. Исходный запрос:
[PLAN_multivendor_overlay.md](PLAN_multivendor_overlay.md).

Тестовое железо: ПК (Ryzen 7 9850X3D, RX 9070 XT, X870E) и ноутбук MSI GF63 (Intel CPU, Optimus: встроенная Intel +
дискретная Nvidia). Я могу запускать только на ПК; на ноутбуке проверяет пользователь (см. «Как тестировать»).

## Коротко

- Больше половины программы уже не зависит от производителя: всё, что идёт через Windows (WMI, DXGI, PDH, SetupAPI,
  IOCTL дисков, EDID, DDC/CI, USB, процессы, сеть, звук), стресс-тесты и бенчмарки.
- От AMD зависят четыре вещи: телеметрия и разгон видеокарты (ADLX), температура, мощность и напряжения CPU (PawnIO
  AMDFamily17 + RyzenSMU), тайминги памяти (регистры контроллера памяти AMD), FreeSync и SAM (ADLX).
- Главная проблема не сам AMD-код, а то, что **имя бэкенда зашито в идентификаторы датчиков**: `gpu.<имя>.adlx.temp`.
  Эти строки ищут 6 файлов (лимиты стресс-тестов, отчёт, трей, вкладка датчиков...). На Nvidia датчик будет
  называться иначе, и всё это молча покажет пустоту.
- Вторая проблема для ноутбука: **окно программы рисуется на самой мощной видеокарте** (у egui-wgpu по умолчанию
  `HighPerformance`). На Optimus это значит, что Nvidia не уснёт, пока открыт PC Info.
- Хорошая новость: в PawnIO.Modules есть всё нужное для Intel: `IntelMSR` (температуры, RAPL-мощность; все нужные MSR
  в списке разрешённых на чтение), `IntelMCHBAR` (регистры контроллера памяти, только чтение), `SmbusI801`. Значит,
  .NET-библиотека LibreHardwareMonitorLib не нужна.

## 1. Что уже работает на любом железе

| Где | Через что | Замечания |
|---|---|---|
| Overview, OS & Drivers, Motherboard & BIOS | WMI, реестр | таблица чипсетов уже знает Intel Z890…Z490 |
| CPU: имя, семейство/модель, кэши, ядра, инструкции, микрокод | CPUID, `GetLogicalProcessorInformationEx` | микрокод Intel (8 байт) уже учтён; «CCD» показывается только на AMD |
| Загрузка и эффективная частота каждого потока | PDH `Processor Information` | одинаково везде |
| GPU: список всех видеокарт, PCI ID, производитель платы, VRAM, драйвер, DirectX 12 | DXGI, SetupAPI, WMI, D3D12 | уже перебирает **все** адаптеры (iGPU + dGPU) |
| Загрузка GPU по движкам, занятая VRAM / shared | PDH `GPU Engine`, `GPU Adapter Memory` | работает на любой видеокарте, не будит спящую |
| PCIe, Storage, USB, Network & Audio, Processes | SetupAPI, IOCTL, WMI | AMD-only только ширина канала RDNA за PCIe-коммутатором |
| Display: EDID, HDR, частота, DDC/CI-яркость | DisplayConfig, EDID, Monitor Configuration API | FreeSync — через ADLX (см. ниже) |
| Crash history | журнал событий, дампы | модули драйверов AMD / Nvidia / Intel уже различаются |
| Memory: модули, скорость, каналы, расшифровка партномера | WMI | общая часть для DDR4 и DDR5 |
| Стресс-тесты CPU, CPU+RAM, Linpack, Memory, Storage | свой код | набор инструкций (AVX-512 / AVX2 / AVX) выбирается на лету, на ноутбуке без AVX-512 пойдёт AVX2 |
| Стресс-тесты 3D, VRAM, Power; бенчмарк GPU | wgpu (D3D12 / Vulkan) | любой производитель; см. п. 3 про выбор видеокарты |
| Бенчмарки CPU, память, диск | свой код | см. п. 3 про гибридные ядра Intel |
| Трей, экспорт отчёта, планы, история | свой код | трей и отчёт ищут датчики `adlx.*` |

## 2. Что завязано на AMD

| Файл | Что делает | Что нужно для Intel / Nvidia |
|---|---|---|
| `src/adlx.rs`, `native/adlx_shim.cpp`, `build.rs` | ADLX: инфо о GPU, телеметрия, разгон, дисплеи | Nvidia: NVML (+ NVAPI для G-Sync). Intel GPU: IGCL. Сам ADLX остаётся как AMD-провайдер |
| `src/sensors/sources.rs` `AdlxSource` | температуры, мощность, частоты, вентилятор, напряжение GPU | такой же источник на NVML и IGCL |
| `src/sensors/sources.rs` `AmdCpuSource` | Tctl, температуры CCD, мощность пакета (SMN + MSR через PawnIO) | Intel: PawnIO `IntelMSR` — `IA32_PACKAGE_THERM_STATUS`, `IA32_THERM_STATUS` по ядрам, TjMax из `MSR_TEMPERATURE_TARGET`, мощность из RAPL `MSR_PKG_ENERGY_STATUS` |
| `src/sensors/smu.rs`, `src/pawnio.rs` `Smu` | напряжения, FCLK/UCLK, PPT/TDC/EDC, данные по ядрам | у Intel аналога таблицы SMU нет; напряжение ядра — VID из `IA32_PERF_STATUS` (это запрос, а не замер; так и подписать) |
| `src/pawnio.rs` | один модуль на исполнитель; встроены AMDFamily17 и RyzenSMU | добавить IntelMSR (и позже IntelMCHBAR); выбирать модуль по производителю CPU, а не пробовать AMD на Intel |
| `src/collect/memory.rs` `timings()`, `read_ddr5()` | тайминги из регистров UMC AMD | Intel: PawnIO `IntelMCHBAR` (только чтение, только CPU из таблицы модуля) — опционально; иначе «not supported». Сейчас на Intel текст ошибочно советует поставить PawnIO |
| `src/collect/gpu.rs` | плата, архитектура, VBIOS, тип VRAM, версия AMD Software, возможности разгона, FreeSync | Nvidia: NVML (VBIOS, драйвер, PCIe, VRAM); остальное «not supported». FreeSync/G-Sync — в общий вид «Adaptive sync» |
| `src/collect/display.rs` | FreeSync и родное разрешение из ADLX | G-Sync: NVAPI `NvAPI_Disp_GetVRRInfo`; Intel: IGCL; иначе «N/A» |
| `src/collect/board.rs` | Resizable BAR через D3D12 (общий) + AMD SAM через ADLX | общая часть уже работает; SAM — только AMD |
| `src/collect/pcie.rs` | реальная ширина канала RDNA (Windows видит только внутренний коммутатор) | у GeForce коммутатора нет, Windows видит канал сама; NVML тоже отдаёт ширину и поколение |
| `src/collect/stability.rs` | «GPU tuning now» рядом с вылетами драйвера (`tuning_caps(0)`); совет про AMD Software | брать состояние разгона у провайдера выбранной видеокарты; текст совета под производителя |
| `src/tuning/*`, `src/tuning_log.rs`, `src/ui/tuning.rs` | пресеты, защита от вылетов, лог | трейт `GpuTuner` **уже есть**, реализация одна (`AdlxTuner`). Nvidia — см. п. 5 |
| `src/main.rs` `hwtest` | дамп регистров AMD и таблицы SMU | вывод по провайдеру: на Intel — MSR из IntelMSR |
| `src/collect/cpu.rs` | кодовые имена AMD, «CCD» | кодовые имена Intel; гибридные ядра P/E (см. п. 3) |

## 3. Что рассчитано на одну видеокарту или одного производителя

1. **Идентификаторы датчиков с именем бэкенда.** `gpu.<имя>.adlx.temp`, `.adlx.hotspot`, `.adlx.tbp`... Их ищут:
   `stress/mod.rs` (лимиты и итог), `stress/report.rs` (графики отчёта), `ui/mod.rs` (трей), `ui/sensors.rs`
   (сводка, страницы GPU, выбор по умолчанию), `ui/live.rs` (вкладка разгона), `ui/stress.rs` (живые значения).
   Нужны общие имена: `gpu.<имя>.temp`, `.hotspot`, `.memtemp`, `.power`, `.tbp`, `.clock`, `.memclock`,
   `.voltage`, `.fan`, `.fanduty`, `.usage` — кто бы их ни давал. Выбор датчиков в настройки не сохраняется,
   поэтому переименование ничего у пользователя не сломает.
2. **Окно рисуется на `HighPerformance`-видеокарте** (`main.rs` `graphics()` не задаёт видеокарту, egui-wgpu
   берёт самую мощную). На ноутбуке Nvidia будет работать всё время, пока открыт PC Info. Правильно: рисовать на той
   видеокарте, к которой подключён монитор окна. На ноутбуке это встроенная Intel, на ПК — RX 9070 XT, то есть на
   ПК ничего не изменится.
3. **Опрос спящей Nvidia.** Любой вызов NVML будит дискретную видеокарту Optimus. Перед опросом надо смотреть
   состояние питания устройства через Windows (`DEVPKEY_Device_PowerData`, D0 / D3), это её не будит; пока D3 —
   не опрашивать и показывать «спит». Загрузку и VRAM даёт PDH, он видеокарту тоже не будит.
4. **Вкладка разгона берёт `tuners[0]`** — первую видеокарту. Нужен выбор видеокарты.
5. **Стресс-тесты GPU и бенчмарк**: устройство выбирает wgpu (`HighPerformance`), а подпись «какая видеокарта»
   берётся отдельно — у кого больше VRAM. На ноутбуке обе дадут Nvidia, но на ПК с двумя дискретными они могут
   разойтись. Нужно выбирать видеокарту явно (по LUID) и дать выбор в настройках теста. Лимиты и графики отчёта
   берут максимум по **всем** видеокартам: с iGPU + dGPU надо брать датчики той, что тестируется.
6. **Ключ видеокарты в датчиках — её имя.** Две одинаковые видеокарты дадут одинаковые id. Добавлять « #2».
7. **Гибридные ядра Intel (P / E).** Топология не читает `EfficiencyClass`. Нужно: подписи P/E на вкладке CPU и в
   датчиках; однопоточный бенчмарк привязывать к P-ядру (иначе Windows может посадить его на E-ядро, и результат
   будет плавать); стресс-тест по ядрам — подписи P/E. Если в ноутбуке Intel 10-го поколения или старше, гибридных
   ядер там нет, но код должен это уметь.
8. **Тексты.** «Restart as administrator to see CPU temperature» на Intel без модуля, «Turn on EXPO» (на Intel —
   XMP; уже написано «EXPO (AMD) or XMP (Intel)», ок), совет «AMD Software → Tuning → Reset» в Crash history.

## 4. Библиотеки: что предлагаю и почему

| Задача | Предложение | Лицензия | Почему |
|---|---|---|---|
| Температуры и мощность Intel CPU | PawnIO модуль `IntelMSR` (уже знакомый путь, как AMDFamily17) | LGPL-2.1, блоб без изменений, как сейчас | LibreHardwareMonitorLib — .NET; из Rust пришлось бы поднимать .NET runtime или отдельный процесс. А LHM сам ходит в железо через те же модули PawnIO. Код LHM (MPL-2.0) можно читать как документацию, не копируя |
| Тайминги Intel (опционально) | PawnIO `IntelMCHBAR` | LGPL-2.1 | только чтение, только CPU из таблицы модуля |
| Телеметрия Nvidia | NVML (`nvml.dll` ставится с драйвером), свои объявления ~15 функций через `LoadLibrary`, как `pawnio.rs` | своё объявление функций; DLL не поставляем | полный контроль, когда идёт вызов (важно для Optimus), ни одной новой зависимости. Запасной вариант — крейт `nvml-wrapper` (MIT OR Apache-2.0) |
| G-Sync | NVAPI (`nvapi64.dll` из драйвера) | заголовки NVAPI на GitHub под MIT | `NvAPI_Disp_GetVRRInfo` |
| Телеметрия Intel GPU, Adaptive Sync | IGCL (`ControlLib.dll` из драйвера) | заголовки под MIT | работает на Xe (11-е поколение и новее) и Arc; на старой UHD 630 телеметрии может не быть, тогда «not supported» |
| FPS других игр (фаза 4) | ETW-события Present (как PresentMon) | PresentMon — MIT | обсудим в фазе 4 |

Всё попадёт в `THIRD_PARTY_NOTICES.md`. Кода HWiNFO, GPU-Z и т. п. нет и не будет.

## 5. Ограничения (честно)

- **Hotspot и температура памяти Nvidia** в публичных NVML/NVAPI для GeForce нет. Будет «N/A». В PawnIO есть модуль
  `Nvidia.p`, но читать регистры видеокарты напрямую я бы не стал без отдельного обсуждения.
- **Разгон Nvidia.** NVML умеет лимит мощности и смещения частот только на части драйверов/видеокарт и с правами
  администратора; на ноутбуках это обычно закрыто. Предлагаю в фазе 3 для Nvidia только информацию и телеметрию, а
  вкладка разгона честно скажет «not supported». Записи в железо я сам не проверяю (правило проекта), а Nvidia у
  меня под рукой нет вообще.
- **Напряжение CPU Intel** — VID (что процессор запросил), а не замер, как у AMD SVI3.
- **Тайминги Intel** — только где модуль IntelMCHBAR поддерживает CPU. SPD через SMBus: на DDR4 нужная страница
  выбирается записью на шину — это то же решение, что и EXPO, обсуждаем отдельно.
- **Optimus**: пока Nvidia спит, её температуры и мощности нет (это правильно — иначе разбудим).

## 6. План рефакторинга (фаза 2), маленькими шагами

Принцип: каждый шаг — отдельный коммит, на ПК всё работает как раньше (проверяю я), на ноутбуке — проверяет
пользователь по экспорту отчёта.

**Шаг 0. Проверка текущей сборки на ноутбуке.** До любых изменений: собрать `pcinfo.exe`, пользователь копирует его
на ноутбук, запускает, нажимает Export report и присылает JSON (или `pcinfo --dump > dump.json`). Так мы узнаем,
что падает или врёт уже сейчас. Модель CPU и видеокарты ноутбука тоже оттуда.

**Шаг 1. Модуль `hw`: кто производитель.** CPU — по строке CPUID (`AuthenticAMD` / `GenuineIntel`, уже читается в
`collect/cpu.rs`). Видеокарты — по PCI vendor ID из DXGI (`0x1002` AMD, `0x10DE` Nvidia, `0x8086` Intel), плюс
встроенная/дискретная. `--dump` печатает, что найдено.

**Шаг 2. Общие имена датчиков.** `adlx.temp` → `temp` и т. д., все 6 файлов переходят на общие имена. Поведение на
ПК не меняется (это проверяется: тест трея, отчёт стресс-теста, вкладка датчиков).

**Шаг 3. Трейты провайдеров.** Трейт в Rust — это интерфейс: набор функций, которые обязан иметь тип.
`Box<dyn GpuProvider>` — «какой-то тип с этим интерфейсом», нужная реализация выбирается при запуске (фабрика).

```rust
pub trait GpuProvider: Send + Sync {
    fn adapter(&self) -> &Adapter;                    // имя, LUID, PCI ID, встроенная или нет (из DXGI)
    fn info(&self) -> GpuInfo;                        // VBIOS, тип VRAM, версия драйвера...: всё Option
    fn telemetry(&self) -> Option<Box<dyn Source>>;   // датчики с общими именами
    fn power_state(&self) -> PowerState;              // Active / Sleeping (Optimus)
    fn adaptive_sync(&self) -> Vec<(String, SyncState)>; // FreeSync / G-Sync / Adaptive Sync по мониторам
    fn tuner(&self) -> Option<Arc<dyn GpuTuner>>;     // GpuTuner уже есть
}

pub trait CpuProvider: Send + Sync {
    fn sensors(&self) -> Result<Vec<Box<dyn Source>>, Unsupported>;
    fn memory_timings(&self) -> Result<Section, Unsupported>;
    fn hwtest(&self) -> String;
}
```

`Unsupported` несёт причину текстом: «not supported on this CPU» отличается от «needs administrator».

**Шаг 4. AMD-код в AMD-провайдеры.** `AmdGpu` (ADLX) и `AmdCpu` (AMDFamily17 + RyzenSMU) — тот же код, только
переехавший; плюс `GenericGpu` (DXGI + PDH) и `GenericCpu` (ACPI Thermal Zone) для всего остального. Вкладки GPU,
Display, Board, PCIe, Crash history, Memory берут данные у провайдеров, а не у `adlx` / `pawnio` напрямую.

**Шаг 5. Несколько видеокарт.** Окно рисуется на видеокарте своего монитора; выбор видеокарты на вкладке разгона и в
тестах GPU; лимиты и отчёт по тестируемой видеокарте; проверка D3 перед опросом.

**Фаза 3** (после фазы 2, тоже по шагам): `IntelCpu` (IntelMSR, гибридные ядра, кодовые имена) → `NvidiaGpu` (NVML,
проверка сна, G-Sync через NVAPI) → `IntelGpu` (IGCL, если поддерживается) → тайминги Intel (IntelMCHBAR, если CPU
есть в таблице модуля) → README: таблица железа и «testers wanted».

## 7. Как тестировать на ноутбуке

- Я собираю `target\release\pcinfo.exe` на ПК. Пользователь копирует один файл на ноутбук (нужен только VC++ Runtime,
  он почти всегда уже стоит).
- Пользователь проверяет, что ничего не падает, и присылает экспорт отчёта (`Documents\PC Info reports\*.json`);
  если нужно — `pcinfo --hwtest <файл>` от администратора (PawnIO на ноутбуке тоже нужно поставить для температур
  CPU).
- Удалённый репозиторий (например, приватный на GitHub) удобен, но не обязателен: хватает копирования файла.

## 8. Шаг 0: результаты на ноутбуке (2026-12-07)

MSI Thin GF63 12UC: Core i5-12450H (Alder Lake, 4 P + 4 E ядра, 12 потоков, AVX2 без AVX-512), RTX 3050 Laptop
(10DE:25A2) + Intel UHD (8086:46A3), DDR4-3200 2 × 8 GB, Windows 11 Home. Запуск без прав администратора, PawnIO
не установлен. Программа не упала, все вкладки собрались.

Работает: Overview, CPU (имя, кэши — по ним видно гибрид: 4 × 48 KB + 4 × 32 KB L1d), обе видеокарты на вкладке GPU
(PCI ID, MSI, DirectX 12, ReBAR), Display (EDID, 144 Hz, панель на Intel iGPU — как и ожидалось), PCIe, Storage,
Crash history, OS & Drivers, датчики Windows (загрузка и VRAM обеих видеокарт, ACPI thermal zone, температура NVMe).

Ошибки и пробелы, найденные на ноутбуке:
1. **Memory: «Single channel: A» — неправда.** Модули стоят в `Controller0-ChannelA-DIMM0` и
   `Controller1-ChannelA-DIMM0`: два контроллера по одному каналу, это двухканальный режим. `channel()` смотрит только
   букву канала; нужно считать пары (контроллер, канал). Ложное предупреждение.
2. **Display: пустой раздел «Variable refresh rate».** Без ADLX в нём нечего показать. Нужно не показывать пустой
   раздел или писать «N/A». (Панель: диапазон 48–144 Hz в EDID и флаг continuous frequency — возможно, поддерживает
   Adaptive-Sync.)
3. **PCIe: «Card trained narrower than it can» у RTX 3050 Laptop (4.0 x8 из x16).** В ноутбуке видеокарта так
   разведена на плате, это не неисправность; совет «переставить карту» неуместен. Нужен ноутбучный вариант текста
   (определять ноутбук по Win32_SystemEnclosure.ChassisTypes или батарее).
4. **Тексты под AMD на Intel:** на вкладке CPU — «Tctl and per CCD»; на Memory — «поставьте PawnIO и запустите от
   администратора» (тайминги Intel сейчас не читаются вообще).
5. **Nvidia не спала во время снимка:** движок 3D 14.8 %, Copy 28.8 %, занято 272 MB VRAM. Copy-нагрузка типична для
   Optimus, когда кадр рисует Nvidia, а показывает iGPU — похоже на окно PC Info на `HighPerformance` (п. 3.2), но
   у пользователя ещё открыт NVIDIA Overlay. Проверим сборкой с исправлением.
6. Нет датчиков CPU (ожидаемо без PawnIO; на Intel их и с PawnIO пока нет) и телеметрии Nvidia (ожидаемо, NVML).
7. Мелочь: дата драйвера Nvidia в Win32_VideoController 2026-11-07, в Win32_PnPSignedDriver 2026-07-11 (на ПК для AMD
   совпадают). Проверить позже.

## 9. Nvidia через NVML раньше плана (2026-12-07)

По просьбе пользователя NVML сделан до трейтов (шаги 3–4), отдельным источником, без перестройки AMD-кода:

- `src/nvml.rs` — свои объявления функций NVML (только чтение), `nvml.dll` грузится из System32 (запасной путь —
  `NVSMI`). Там же `power_state()`: состояние питания PCI (D0…D3) из PnP-менеджера Windows, GPU при этом не трогается.
- `src/sensors/nvidia.rs` — датчики с общими именами (`temp`, `tbp`, `powerlimit`, `clock`, `memclock`, `usage`,
  `memload`, `fanduty`). На ноутбуке NVML спрашивается, только пока GPU в D0 **и** счётчики нагрузки Windows (как в
  Диспетчере задач) видели работу за последние 15 с — иначе опрос раз в секунду мог бы не давать GPU уснуть после игры.
  На ПК (карты не спят) опрос всегда.
- Вкладка GPU: раздел «NVIDIA details (NVML)» (только если GPU уже не спит), номер драйвера NVIDIA из версии Windows
  (32.0.15.6614 → 566.14) — без NVML.
- `pcinfo --hwtest nv.txt`: все чтения NVML и опыт «засыпает ли GPU без вопросов и при опросе раз в секунду». По его
  итогам решим, нужен ли фильтр по нагрузке.

Не проверено на железе: на этом ПК нет Nvidia. Проверка — на ноутбуке пользователя (RTX 3050 Laptop).

## 10. Шаг 1 сделан (2026-12-07)

`src/hw.rs`: производитель CPU (CPUID), все видеокарты из DXGI с производителем по PCI ID, встроенная или
дискретная и засыпает ли она. Тип берётся у ядра графики Windows (`D3DKMTQueryAdapterInfo`, флаги HybridIntegrated /
HybridDiscrete / RuntimePowerManagement) — это не будит видеокарту. Windows ставит эти флаги только на ноутбуках с
двумя GPU; иначе — догадка (Intel с малой своей памятью; у AMD встроенные называются «... Graphics»). Флаг
RuntimePowerManagement есть и у настольной RX 9070 XT, поэтому «засыпает» пишем только для HybridDiscrete. Узел PnP
видеокарты ищется по `DEVPKEY_Gpu_Luid`; туда же переехали `power_state()` / `awake()`. Видно в `--dump`, `--hwtest`
и на вкладке Overview (строка Type).

## 11. Шаг 3 сделан (2026-12-07)

`src/providers`: по трейту на компонент, реализация выбирается при запуске по тому, что нашёл `hw`.

- `GpuProvider` (`gpu()`, `library()`, `telemetry()`): `AmdGpu` (ADLX; свой индекс в ADLX ищет по LUID),
  `NvidiaGpu` (NVML в своём потоке, опрос только пока видеокарта не спит), `GenericGpu` (только счётчики Windows и
  объяснение, чего нет). Датчики создаются по одному источнику на видеокарту.
- `CpuProvider` (`sensors()`, `memory_timings()`, `hwtest()`): `AmdCpu` (PawnIO: SMN/MSR, таблица SMU, тайминги
  DDR5) и `GenericCpu` (Intel и прочие: «пока не читается», без совета ставить PawnIO). Вкладка Memory, датчики и
  `--hwtest` берут данные только у провайдера; `is_amd()` больше нигде не нужен.
- `hw::gpus()` ищет узлы видеокарт только среди устройств класса Display (быстро), у `Gpu` есть адрес PCI.
- На ПК с AMD имена датчиков, заметки и вкладки не изменились (проверено `--hwtest` и `--dump`).

## 12. Вылет на ноутбуке с Radeon 660M (0.1.4 → 0.1.5, 2026-12-07)

Ноутбук девушки: встроенная Radeon 660M (Ryzen 6000). `crash.log`: access violation в `pc_adlx_gpu_info`
(`native/adlx_shim.cpp`, вызов `IADLXGPU3::VRAMBitRate`, чтение адреса `0xFFFF…FFFF`; адрес разобран по pdb через
dbghelp). Драйвер отдал интерфейс `IADLXGPU3` с другим набором функций, чем в нашем SDK 2.0: вызов функции из
«хвоста» таблицы попал в чужой код и испортил объект, следующий вызов упал. Макрос `ADLX_SUCCEEDED` из SDK ещё и
вызывал функцию до трёх раз при ошибке.

Исправление: шим спрашивает версию ADLX у драйвера (`ADLXQueryFullVersion`) и вызывает интерфейсы-расширения
только начиная с их «Minimum version» из справки AMD (GPU1, TuningServices1, DisplayServices2 — 1.2; Metrics1 — 1.3;
GPU2, Metrics2, ManualPowerTuning1 — 1.4; GPU3, Metrics3 — 1.5). `HighestVRAMBandwidth` — с 1.5.0.124 (проверено на
Adrenalin 26.11.2, который сообщает ADLX 1.5.0.124 — старше SDK 2.0), `VRAMBitRate`/`VRAMBandwidth` больше не
вызываются (нигде не показывались). Свой `ADLX_SUCCEEDED` вызывает функцию один раз. Версия видна на вкладке GPU
(«ADLX in the driver») и в `--hwtest` (часть `== amd adlx`). На ПК вывод `--dump` не изменился, кроме этой строки.

## 13. Шаг 4 сделан (2026-12-07)

У `GpuProvider` появились функции с телом по умолчанию («ничего не известно»), производитель реализует только то, что
умеет его библиотека: `info()` (плата, архитектура, память, VBIOS, строки драйвера, свои разделы), `pcie_link()`
(настоящая ширина канала у RDNA), `resizable_bar()` (AMD SAM), `displays()` (`DriverDisplay`: FreeSync/G-Sync с
подсказкой, где включить, канал DisplayPort, HDCP, формат пикселей, переключатели драйвера) и `tuner()` (разгон или
причина, почему его нет). AMD-код переехал в `providers/amd_gpu.rs` (включая `AdlxTuner` и раздел с диапазонами
разгона), NVIDIA — в `providers/nvidia_gpu.rs`. Вкладки GPU, Display, Board, PCIe, Crash history, журнал разгона и
список видеокарт для разгона (`tuning::tuners()`) берут всё у провайдеров; напрямую к ADLX/NVML обращаются только
провайдеры, датчики и диагностика (`--dump`, `--hwtest`). На ПК вывод не изменился (кроме порядка строк Driver).
