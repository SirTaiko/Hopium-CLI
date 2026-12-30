# Руководство по Hopium-CLI

Hopium-CLI запускает сетевое ядро [Hopium-core](https://github.com/SirTaiko/Hopium-core) и принимает прежние JSON-файлы. В репозитории CLI находятся команды, схема конфигурации, журнал процесса и локальный gRPC. Репозитории должны лежать рядом как `Hopium-CLI/` и `Hopium-core/`. Нужна ревизия Hopium-core `e60cb980a668` или совместимая с ней. Корневой Cargo.toml CLI подключает локальные htrio-quinn, htrio-quinn-proto и shaped-rustls. Команда `python3 tests/check_quinn_proto.py` сверяет граф обычной и серверной сборок без внешних подмен. Отдельная рабочая копия Hopium-netstack не требуется.

[English README](../README.md) · [Запуск](#запуск) · [Локальная пара Hysteria2](#локальная-пара-hysteria2) · [Встраивание в приложение](#встраивание) · [Конфигурация](#граница-конфигурации) · [Проверки](#проверки)

## Запуск

В проекте закреплён Rust 1.101.0, минимальная версия 1.97.1. Для воспроизводимой сборки используйте [проверенную ревизию ядра 46126a48d286](https://github.com/SirTaiko/Hopium-core/commit/46126a48d2862c963aa00eeaa4cdbaa16e660d2263108bb62c55ca43c18465b0). Нужны компилятор C/C++ и CMake. В соседнем каталоге Hopium-core должны быть согласованные локальные htrio-quinn 0.11.21 и htrio-quinn-proto 0.11.28. Cargo скачивает закреплённые версии зависимостей. Выполните эти команды из корня репозитория, чтобы запустить локальный прокси HTTP/SOCKS5 на порту 1080. Права администратора для этого примера не нужны.

> Если вы обновляете установку с постоянным FakeIP, перед первым запуском прочитайте [инструкцию по переносу хранилища](../../Hopium-core/doc/dns.md#перенос-хранилища-при-обновлении-hopium-core).

```bash
cargo build --release --locked --bin hopium-cli
target/release/hopium-cli check -c examples/local-proxy.json
target/release/hopium-cli run -c examples/local-proxy.json
```

Команда `format -c FILE` печатает весь отформатированный JSON в stdout, включая имеющиеся в нём реквизиты доступа. `check` проверяет типы, ссылки, параметры TLS и локальные PEM-файлы. Сокеты и FakeIP-хранилище открывает `run`.

CLI принимает `version`, `--disable-color`, `-D` для рабочего каталога, `-c` для файла и `-C` для каталога JSON. Входные пути сортируются по имени. Объекты объединяются рекурсивно, массивы дополняются, для скаляра сохраняется первое значение. Относительные пути идут от рабочего каталога. Общий предел входных данных составляет 4 МиБ.

Сборка по умолчанию поддерживает локальную gRPC-службу из `services[].type=api`. Она слушает только loopback и требует Bearer-токен `secret` для каждой команды. Поддержаны режимы Rule/Direct, наблюдение за группами, выбор направления, закрытие соединений, DNS A, суммарные счётчики по маршрутам и горячая конфигурация. Для файла, открытого через `-c`, горячее применение читает соседний `.pending` и сверяет SHA-256 запроса. Для профиля с селектором `vpn-select` и прямым участником `direct` CLI поднимается в Direct. Настройки журнала и службы управления фиксируются при запуске. Для их изменения перезапустите CLI.

### Облегчённые сборки

По умолчанию включены `client`, `server` и `cli-api`. Для сборки отдельного варианта отключите настройки по умолчанию и выберите нужные возможности.

```bash
cargo build --release --locked -p hopium-cli --no-default-features --features client
cargo build --release --locked -p hopium-cli --no-default-features --features server
```

В обоих вариантах доступны локальные SOCKS5, HTTP и mixed, маршрутизация, DNS, Direct и исходящие VLESS и Hysteria2. Группа `client` добавляет `tun`, `process` и `fakeip`. Группа `server` добавляет `vless-inbound` и `hysteria2-inbound`. Флаги можно комбинировать по отдельности, например `--features server,tun,cli-api`. CLI проверяет доступность указанных в конфигурации компонентов при `check` и `run`.

Для Linux есть [отдельная сборка CLI с PGO](build-optimisation.md). Она использует два профиля исполнения для клиента и сервера.

### Локальная пара Hysteria2

Остановите локальный прокси из предыдущего примера, чтобы освободить порт 1080. Соберите CLI с настройками по умолчанию. В первом терминале из корня репозитория выполните команды ниже. Они создают временный каталог, локальный центр сертификации и сертификат для localhost, затем запускают сервер.

```bash
core="$PWD/target/release/hopium-cli"
work=$(mktemp -d)
cp examples/{client,server}.json "$work/"
cd "$work"
umask 077
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=Loopback-CA \
  -addext 'basicConstraints=critical,CA:TRUE' -keyout ca.key -out ca.pem
openssl req -new -newkey rsa:2048 -nodes -subj /CN=localhost -keyout server.key -out server.csr
printf '%s\n' 'subjectAltName=DNS:localhost' 'extendedKeyUsage=serverAuth' > server.ext
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
  -days 1 -extfile server.ext -out server.pem
echo "$work"
"$core" run -c server.json
```

Во втором терминале перейдите в выведенный временный каталог и выполните `/путь/к/hopium-cli run -c client.json`. Клиент слушает `127.0.0.1:1080`, сервер — `127.0.0.1:18443/udp`.

Для проверки запустите в третьем терминале `python3 -m http.server 18080 --bind 127.0.0.1 --directory /путь/к/публичной/тестовой/папке`. Оставьте ключи и сертификаты вне этой папки. В четвёртом терминале выполните запрос через прокси.

```bash
curl --noproxy '' --proxy socks5h://127.0.0.1:1080 http://127.0.0.1:18080/
```

При успешной проверке curl выведет содержимое страницы с локального HTTP-сервера. Остановите процессы с помощью Ctrl+C и удалите временный каталог с тестовыми ключами.

### Встраивание

Для встраивания в своё приложение используйте [Rust API Hopium-core](../../Hopium-core/doc/guide.md) и [пример запуска](../../Hopium-core/examples/embed.rs). CLI вызывает тот же API из [адаптера JSON](../src/config/mod.rs).

## Граница конфигурации

Для переноса постоянного FakeIP из sing-box см. [подготовку профилей и откат](fakeip.md).

Вход `tun` использует [встроенный TCP/IP-стек на Rust](../../Hopium-core/doc/native-stack.md). В существующем профиле удалите `inbounds[].stack`, включая пустую строку. Никакого нового значения добавлять не нужно.

Каждый файл должен содержать один JSON-объект без комментариев и повторяющихся имён полей. CLI проверяет документ по JSON Schema и создаёт типизированные параметры. Ядро проверяет зависимости между объектами. Относительные пути CLI отсчитываются от рабочего каталога. Пустые или пропущенные теги подписываются индексом в соответствующем списке. Имена входов, выходов и DNS проверяются отдельно. Без настроенных выходов используется Direct, без `route.final` — первый выход. [Схема](config.schema.json)

Поле `optimisation` верхнего уровня задаёт приоритеты исполнения независимо от флагов Cargo. По умолчанию используется `"client"`, в том числе в сборке `--features server`. В [серверном примере](../examples/server.json) явно задано `"optimisation": "server"`. Без `TOKIO_WORKER_THREADS` CLI ограничивает клиент двумя рабочими потоками Tokio, а сервер использует штатный выбор Tokio. Для изменения числа потоков запустите процесс заново.

| Настройка | `client` | `server` |
|---|---:|---:|
| TCP_NODELAY на принятом SOCKS5-сокете | В Linux включён для TCP через Hysteria2 и VLESS Vision, иначе по умолчанию ОС | Включён |
| Ёмкость одного кольца собственного Wintun | 1 МиБ | 16 МиБ |
| GSO для TCP в собственном Linux TUN | При поддержке ОС | При поддержке ОС |
| Сегментов в агрегате TCP при записи в Linux TUN с GSO | До 24 | До 48 |
| Лимит очереди отдачи на поток TUN для UDP до 256 байт | 256 | 256 |
| Для UDP 257–2048 байт | 16 | 32 |
| Для UDP свыше 2048 байт | 4 | 4 |
| Активные и открываемые TCP-соединения на TUN | 4096 | 16 384 |
| Очередь TCP от приложения к прокси, верхний предел | 512 КиБ | 2 МиБ |
| Очередь TCP от прокси к приложению, верхний предел | 128 КиБ в Windows, 512 КиБ в других ОС | 2 МиБ |
| Лимит событий ввода-вывода за один опрос Tokio в CLI для Windows | 64 | По умолчанию Tokio |
| Буфер отправки Windows для TCP через VLESS/REALITY | До 4 МиБ при установке соединения менее чем за 2 мс | По умолчанию Windows |
| Общий бюджет очередей TCP на один TUN | 64 МиБ | 256 МиБ |
| Буфер копирования TCP через Vision или Hysteria2 на Windows вне TUN | 32 КиБ | 8 КиБ |
| Буфер отдачи исходящего Vision на пути Linux splice | 32 КиБ | 8 КиБ |
| Буфер ответа от сайта на входящем Vision в Linux | 8 КиБ | 32 КиБ |
| Чтение Vision до переключения на Linux splice | 8 → 16 КиБ при заполнении | 8 → 16 КиБ при заполнении |
| Передача готовых данных Vision в TCP на Linux после исключения splice | 8 → 16 → 64 → 128 КиБ | 8 → 16 → 64 → 128 КиБ |
| [Пул TCP на один выход Hysteria2](../../Hopium-core/doc/hysteria2.md#пул-исходящих-соединений) | 1 | От 1 до 4 при нехватке разрешённых потоков QUIC |
| Hysteria2 с заданной полосой или Brutal | 1 | 1 |
| QUIC-подключения на вход Hysteria2, включая авторизацию, без `quic_peer_limit` | 32 | 1024 |
| Учётные записи на слушатель Hysteria2 | 1024 | 1024 |
| Общий предел удерживаемых блоков TCP на вход Hysteria2, `stream_send_budget` | 64 МиБ по умолчанию | 64 МиБ по умолчанию |
| Общий предел удерживаемых блоков TCP при нескольких выходах Hysteria2, Linux и Windows | 32 МиБ | 32 МиБ |
| Входящий Hysteria2, обычные датаграммы на очередь приёма / назначения / ответа | 16 / 16 / 16 | 64 / 64 / 64 |
| Исходящий Hysteria2, приём датаграмм 257–2048 байт | 16 | 16 |
| [UDP-сокеты слушателя Hysteria2 в Linux](../../Hopium-core/doc/hysteria2.md#один-порт-на-несколько-очередей-приёма) по умолчанию | Один | Шесть при 2 потоках Tokio без запроса параллельного чтения, иначе по числу потоков до четырёх |
| Отдельный поток приёма UDP для входов HY2 в Linux | По запросу | При 2 рабочих потоках и 6 сокетах либо при ≥4 потоках и ≥4 сокетах |
| Слоты входящих подключений / зарегистрированные потоки | 256 / 512 | 2048 / 4096 |
| Записи DNS-кэша при лимите 8 МиБ сериализованных данных | 1024 | 8192 |
| Одновременные пробы URLTest на группу | 8 | 16 |
| Рабочие потоки Tokio в CLI | До двух доступных CPU | По доступным CPU |

Пределы удерживаемых блоков применяются по фактической записи. Открытое соединение без данных не отнимает часть полосы у соседей. Общий предел не равен RSS процесса. [Как учитываются блоки и подтверждения](../../Hopium-core/doc/hysteria2.md#очередь-отправки-и-подтверждения)

У каждого входа Hysteria2 свой [`quic_peer_limit`](../../Hopium-core/doc/hysteria2.md#предел-подключений), от 1 до 65 535. Параметр меняется без перезапуска. Увеличение до 10 000 само по себе не даёт 10 000 одновременных TCP-передач. Лимиты учётных записей, слотов и потоков из таблицы действуют независимо.

### Параллельное чтение UDP на Linux

В `examples/server.json` поля `udp_sockets`, `udp_receive_thread` и `udp_parallel_intake` опущены. Ядро выбирает режим при запуске по числу рабочих потоков Tokio. На двух рабочих потоках профиль `server` использует шесть сокетов, на шести сохраняет четыре. В обоих случаях приём выделен в отдельный поток. При увеличении числа сокетов на каждый выделяется отдельная пара буферов. Число очередей сетевой карты не меняется.

Для возврата к прежним настройкам на двух потоках добавьте к входу Hysteria2 поля из этого фрагмента. На шести потоках достаточно оставить поля незаданными.

```json
{
  "udp_sockets": 2,
  "udp_receive_thread": false,
  "udp_parallel_intake": false
}
```

Явный выбор каждого поля имеет приоритет. При включении одного `udp_parallel_intake` без указания `udp_sockets` в профиле `server` запрашивается по сокету на рабочий поток до четырёх включительно. Для включения параллельного чтения с ручным выбором сокетов используйте следующий фрагмент.

```json
{
  "udp_sockets": 4,
  "udp_receive_thread": true,
  "udp_parallel_intake": true
}
```

Запустите CLI с четырьмя или более рабочими потоками Tokio, например `TOKIO_WORKER_THREADS=4 ./target/release/hopium-cli run -c server.json`. Проверьте в журнале уровня `info` строку `Hysteria2 UDP intake`. Число `parallel_readers` должно совпасть с числом сокетов. При возврате к обычному приёму причина указана в `fallback`. Для этого режима нужны 2–4 сокета, отдельный поток приёма и поддерживаемый размер группы UDP. У входа остаётся один порт и одна таблица соединений.

Чтобы отключить параллельный приём, задайте `"udp_parallel_intake": false` либо удалите поле и перезапустите CLI. При смене режима через SIGHUP продолжит работать прежняя ревизия. Изменять только `quic_peer_limit` можно через SIGHUP без разрыва действующих соединений.

Если вход Hysteria2 окончательно отказал, CLI продолжает обслуживать остальные входы и их соединения. При потере последнего входа трафика CLI останавливает ядро и локальный API, освобождает порты и завершается с ошибкой. Супервизор может перезапустить процесс. Активный TUN считается входом трафика. Служебный gRPC в подсчёт не входит. Штатная остановка по SIGTERM или Ctrl+C сохраняет успешный код выхода.


В Linux для Hysteria2 можно задать [`udp_receive_buffer_size`](../../Hopium-core/doc/hysteria2.md#буферы-udp-в-linux) отдельно на входе и на конкретном выходе. Это запрос размера буфера одного UDP-сокета в байтах. Системные ограничения хоста сохраняются. Поле `stream_send_budget` относится только к входу и ограничивает объём передаваемых в потоках данных, которые ещё удерживает QUIC.

Размер [окна приёма одного потока QUIC](../../Hopium-core/doc/hysteria2.md#окно-приёма-одного-потока) задаёт поле `quic_stream_receive_window` на входе и выходе Hysteria2. По умолчанию оно равно 8 МиБ.

При большом числе медленно читающих приложений на одном клиенте доступен отдельный параметр выхода [`quic_receive_window`](../../Hopium-core/doc/hysteria2.md#медленно-читающие-приложения). Он ограничивает приём потоковых данных на соединение. На быстром пути с большой задержкой слишком маленькое окно ограничит скорость.

В Hysteria2 по умолчанию клиент ждёт подтверждения назначения. [Параметр выхода `fast_open`](../../Hopium-core/doc/hysteria2.md#подтверждение-назначения-и-fast_open) позволяет отправить данные до подтверждения. При позднем отказе локальное приложение может уже получить успешный ответ SOCKS5 или CONNECT. Это расширение Hopium-core.

Проверка времени установки TCP-соединения в Windows охватывает разрешение имени, выбор пути и подключение к серверу. Если прошло 2 мс и больше, действует автоматический подбор буфера Winsock. При быстром подключении ядро может поднять предел `SO_SNDBUF` для этого сокета до 4 МиБ. Уже установленный больший предел сохраняется.

Оба профиля включают `TCP_NODELAY` на исходящем сокете VLESS/REALITY. После аутентификации входящего Vision он включается на принятом соединении для TCP и XUDP, а для TCP также на соединении к целевому сайту через Direct.

Для собственного Wintun и собственного Linux TUN смена профиля требует перезапуска. В остальных случаях новые лимиты допуска применяются к новым подключениям, текущие учитываются до закрытия. Размер таблицы TUN определяется при создании устройства. Число UDP-сокетов Hysteria2 выбирается при создании слушателя и сохраняется при горячей смене профиля. CLI выбирает число рабочих потоков при запуске и учитывает явное значение `TOKIO_WORKER_THREADS`. При встраивании исполнитель Tokio принадлежит приложению.

| Подсистема | Работающий объём |
| --- | --- |
| Локальные входы | SOCKS5 CONNECT и UDP ASSOCIATE, HTTP CONNECT и HTTP/1 forward proxy, mixed, пароль по списку пользователей. SOCKS5 outbound поддерживает TCP. |
| Правила | Упорядоченные route/resolve/reject и логические условия, process_name, домен, regex, суффикс, CIDR и IP-наборы GeoIP .srs. Sniff распознаёт DNS, HTTP, TLS и QUIC Initial. [Поведение и поддержанные варианты SRS](../../Hopium-core/doc/routing.md) |
| Выбор выхода | Selector, прерывание соединений по настройке. URLTest для конечных TCP-совместимых выходов делает HTTP(S) HEAD, учитывает интервал, допуск по задержке, простой и DNS каждой пробы. Rust API даёт результаты по выходам. |
| DNS | UDP, TCP, DoT, DoH, системное разрешение адресов, hijack TCP/UDP DNS, постоянный IPv4 FakeIP и обратная подстановка домена. [Точные условия](../../Hopium-core/doc/dns.md) |
| TUN | Проверены Linux TUN и Windows Wintun, автоматические и ручные маршруты, исключения, системный DNS, строгая маршрутизация и очистка. [Встроенный стек](../../Hopium-core/doc/native-stack.md) обслуживает пакеты TCP в процессе. [Сетевая политика](../../Hopium-core/doc/network-policy.md) · [MTU, фрагментация и ICMP](../../Hopium-core/doc/mtu.md) · [Проверки Windows](../../Hopium-core/doc/windows.md) |
| Горячее применение | `apply_controlled` сверяет ожидаемую ревизию и применяет конфиг, Rule/Direct и выбор групп одной операцией. На принадлежащем ядру TUN можно менять MTU и исключения, на Linux также `auto_redirect`. Адреса и стек TUN, другие listeners, идентичность FakeIP-хранилища и уровень логирования требуют перезапуска. В Unix CLI перечитывает файл по SIGHUP. |

`Engine::start_controlled` принимает начальный режим и выбор групп до открытия TUN. `Engine::control` меняет режим и селекторы на действующей ревизии. `Engine::groups` показывает фактический выбор URLTest для TCP и UDP, а `Engine::route_traffic` считает трафик через Direct и прокси за весь запуск. [Жизненный цикл и статистика](../../Hopium-core/doc/architecture.md)

Проверенные поля, протоколы и сценарии перечислены в матрице. Интеграция с приложением, OpenConnect и Zapret2 выделены в отдельные этапы. [Матрица требований](../../Hopium-core/doc/parity.md) · [Исходный документ](../../Hopium-core/doc/native-vpn-core-codex-prompt.md)

## Проверки

### Сборка и тесты

```bash
cargo fetch --locked
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --release --locked --bin hopium-cli
python3 tests/generated_profiles.py --core target/release/hopium-cli
python3 tests/server_example.py target/release/hopium-cli
```

Для Windows предусмотрены [отдельные команды проверки Wintun и системной политики](../../Hopium-core/doc/windows.md). Исходники и тесты Linux-помощника приведены в [описании TUN](../../Hopium-core/doc/network-policy.md).

Для межоперабельности нужен оригинальный исполняемый файл sing-box, Python 3.11+ и OpenSSL. Повторите команды для каждой версии. Тесты создают синтетические реквизиты. Сценарии со сменой маршрутов и MTU выполняются в изолированных сетевых пространствах Linux.

```bash
export SING_BOX_BIN=/абсолютный/путь/к/sing-box
export HOPIUM_CLI_BIN="$PWD/target/release/hopium-cli"
python3 tests/vless_vision_interop.py "$HOPIUM_CLI_BIN" "$SING_BOX_BIN"
python3 tests/vless_udp_idle.py "$HOPIUM_CLI_BIN" "$SING_BOX_BIN"
python3 tests/fakeip_handoff.py --core "$HOPIUM_CLI_BIN" --sing-box "$SING_BOX_BIN"
python3 tests/hysteria_recovery.py "$HOPIUM_CLI_BIN" "$SING_BOX_BIN" --loopback
cargo test --locked --test hysteria_interop -- --ignored
sudo unshare --net python3 tests/linux_tun.py "$HOPIUM_CLI_BIN" "$SING_BOX_BIN"
sudo unshare --net python3 tests/linux_tun.py "$HOPIUM_CLI_BIN" "$SING_BOX_BIN" --protocol hysteria2 --mtu 1500 --backpressure
sudo unshare --net python3 tests/linux_pmtu.py "$HOPIUM_CLI_BIN" "$SING_BOX_BIN"
sudo unshare --net python3 tests/linux_pmtu.py "$HOPIUM_CLI_BIN" "$SING_BOX_BIN" --impaired
sudo unshare --net python3 tests/hysteria_recovery.py "$HOPIUM_CLI_BIN" "$SING_BOX_BIN"
```

См. также [проверки](../../Hopium-core/doc/verification.md), [архитектуру и ограничения](../../Hopium-core/doc/architecture.md) и [лицензии](../../Hopium-core/doc/licenses.md).

### Совместимость и поддержка протоколов

На Linux и Windows 11 с оригинальным SagerNet sing-box 1.15.0-alpha.17 проверены **VLESS + REALITY + Vision** с профилями Chrome 133 и Firefox 148 и **Hysteria2**. Для каждого протокола проверены TCP и UDP, клиентская и серверная роли. Предыдущие проверки на Linux и Windows Server 2022 охватывали sing-box 1.14.6 и 1.15.0-alpha.15. [VLESS](../../Hopium-core/doc/vless.md) · [Hysteria2](../../Hopium-core/doc/hysteria2.md)

Hopium-core использует собственные [кадры VLESS, Vision и XUDP](../../Hopium-core/doc/vless.md#обработка-кадров). Встроенный TCP-стек передаёт блоки данных в Hysteria2 через `Bytes`.

[Работа сервера с 1000 профилями](../../Hopium-core/doc/server-scaling.md) · [Проверка соединений, DNS и горячего применения на Linux и Windows](../../Hopium-core/doc/connection-checks.md) · [Предыдущие исправления TCP, UDP, DNS и маршрутизации](../../Hopium-core/doc/reliability-audit.md)
