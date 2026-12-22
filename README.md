# Cratewave

Reproductor de archivos locales para Linux. La primera apertura inicia un servidor
por usuario y las siguientes se conectan a la misma sesión. Puedes cerrar la TUI
con `q` y la reproducción continúa.

## Instalación

El paquete precompilado de GitHub Releases es para Arch Linux x86_64 y requiere
las bibliotecas de los paquetes `mpv`, `ffmpeg` y `libpipewire`. El espectro en vivo
usa PipeWire con WirePlumber.

```sh
mise use -g github:ggonzalesd/cratewave@latest
mise exec -- cratewave --version
mise exec -- cratewave
```

Mise instala un solo ejecutable. Al abrir Cratewave, este inicia otra instancia
del mismo ejecutable en segundo plano si todavía no hay un servidor. El cliente
y el servidor comparten la sesión y el servidor sigue reproduciendo al cerrar
la TUI.

## Desarrollo

Requiere mise, un compilador de C, `pkg-config` y los headers de `libmpv`,
`libavformat`, `libavcodec`, `libavutil` y `libswresample`. Usa el bus D-Bus
de sesión para MPRIS. En Arch, las bibliotecas y sus headers vienen con los
paquetes `mpv` y `ffmpeg`. El programa enlaza las bibliotecas directamente.
Las pruebas usan el ejecutable `ffmpeg` para generar muestras de audio.

```sh
mise trust
mise exec -- cargo build --workspace
mise run check
mise exec -- cargo run -p cratewave -- --help
```

El workspace fija el toolchain de Rust en `mise.toml`. El formato de Rust usa
dos espacios. Los adaptadores nativos están en `crates/music/native`.

## Uso

Estos ejemplos usan el binario resultante en el PATH. Durante el desarrollo
también puedes usar `mise exec -- cargo run -p cratewave --` seguido de los mismos
argumentos.

```sh
cratewave
cratewave ./audios/tema.mp3
cratewave play ~/Music/tema.opus
cratewave enqueue ~/Music/otro.mp3 ~/Music/video.avi
cratewave enqueue ~/Music/álbum
cratewave playlist save favoritos
cratewave playlist load favoritos
cratewave playlist import directo ~/Music/concierto
cratewave filter bass
cratewave status
cratewave shutdown
```

`cratewave ./audios/tema.mp3` reproduce un archivo en primer plano con su
propia instancia. Termina al llegar al final o al pulsar `q`. Usa Espacio
para pausar, las flechas para saltar cinco segundos e `i` para ver la
información del archivo. Usa la misma forma de onda interactiva, espectro
(`v`), volumen (`+/-`) y ecualizador (`e/f`) de la TUI del servidor. Si el
servidor está reproduciendo otra pista, ambas
pueden sonar a la vez. `cratewave play archivo.mp3` usa la cola del servidor.

AVI y otros contenedores de video se abren en modo audio. La cola, las listas
guardadas, el volumen, el EQ y la posición se guardan en el directorio de estado
XDG. Al volver a arrancar el servidor, la pista guardada se abre en pausa.
Cuando la TUI detecta una compilación distinta en el servidor, recomienda
`cratewave restart`. Ejecútalo desde la versión que quieras usar cuando puedas
interrumpir la reproducción. El comando guarda la sesión y arranca el servidor
con el binario seleccionado. La TUI se reconecta y el audio vuelve en pausa.

Si una pista falta, está dañada o no contiene audio, Cratewave pasa a la
siguiente. La barra inferior muestra el archivo y el motivo durante 12 segundos,
la lista lo marca con `✗` y el servidor lo anota en `server.log`. Pulsa `i` sobre
la pista para volver a ver el motivo. Los fallos del dispositivo de audio
detienen la reproducción sin saltar pistas.

La TUI adapta el diseño al ancho de la terminal. `a` agrega archivos o
carpetas. Las carpetas se recorren por orden de ruta, incluidas las subcarpetas
y los enlaces simbólicos.
Al agregar, el servidor omite las rutas que ya están en la cola y las
repetidas de la misma operación, incluso si se pasaron como enlaces
simbólicos al mismo archivo. `play` reproduce la primera ruta solicitada,
usando la entrada existente cuando ya está en la cola.
`playlist import` crea una lista aparte y deja intacta la cola actual.
En la vista de playlists, selecciona una y pulsa `Enter` para abrir sus
pistas. Agregar, quitar o reordenar pistas dentro de la playlist abierta
actualiza esa misma lista al instante. `s` guarda la playlist activa o pide
un nombre si no hay ninguna. `S` abre Guardar como. `Tab` recorre la cola,
la biblioteca y el catálogo de playlists, `J/K`
mueve la entrada seleccionada y `/` filtra la cola mientras escribes. La
búsqueda encuentra las pistas que contienen todas las palabras en el título,
artista, álbum, fecha o ruta.
`Enter` conserva el filtro y `Esc` lo cancela o lo borra. Pulsa `?` para ver
los atajos. Las flechas izquierda y derecha saltan cinco segundos, y un clic
en la forma de onda salta a ese punto de la pista. Las portadas se buscan en
las etiquetas del archivo y junto a él: una imagen con el nombre de la pista, o
`cover`, `folder`, `front`, `album`, `albumart` o `artwork`, en JPEG, PNG, WebP,
GIF o BMP y sin distinguir mayúsculas. La vista amplia las muestra como imágenes
en terminales compatibles con los protocolos de Kitty, Sixel o iTerm2, y con
bloques Unicode de color en las demás. `MUSIC_IMAGES` fuerza un modo: `blocks`,
`kitty`, `sixel` o `iterm2`.

La biblioteca agrupa las pistas de la cola por artista y álbum. `Enter` abre un
grupo o reproduce una pista y `Esc` vuelve atrás. Si falta la etiqueta de
artista, se deduce de nombres como `Artista - Título.mp3`. El servidor lee las
etiquetas de la cola y las playlists en segundo plano y las guarda en caché.

`e` abre el ecualizador de cinco bandas. Usa `↑/↓` para seleccionar la banda,
`←/→` para ajustar la ganancia entre −12 y +12 dB, `0` para aplanar la curva y
`Enter` para aplicar los cambios. `f` selecciona un preset.

`x` abre los efectos de reverberación y eco. La reverberación simula una sala
(`Room`), un auditorio (`Hall`) o una catedral (`Cathedral`). El eco permite
ajustar el tiempo entre repeticiones y cuánto conserva cada una. `Enter` aplica
los cambios sin cerrar la ventana y `0` apaga ambos. Se combinan con el
ecualizador, se guardan con la sesión y también se controlan desde la terminal:

```sh
cratewave effects --reverb 30 --space hall
cratewave effects --echo 25 --delay 350 --feedback 40
cratewave effects --off
```

Desde la vista de pistas, `i` muestra el archivo seleccionado, su ruta
real, tamaño y los metadatos disponibles. `c` copia la pista seleccionada a otra playlist.
`1`–`5` le asigna estrellas y `0` quita la puntuación. La puntuación se guarda
por ruta de archivo y aparece en cualquier playlist que contenga esa pista.
En el catálogo, `d` pide confirmación para borrar la playlist. Al quitar
pistas y playlists, los archivos de audio siguen en disco.

Si tu terminal usa una Nerd Font Mono, abre la TUI con
`MUSIC_ICONS=nerd cratewave` para activar los iconos. La barra inferior muestra
el estado de reproducción, volumen, EQ, repetición y reproducción aleatoria.

Pulsa `v` para abrir el espectro en vivo. La vista lineal muestra de izquierda
a derecha los graves, medios y agudos con una escala de frecuencia y nivel.
Pulsa `m` para alternar entre la vista lineal y el círculo en braille. Ambas
reaccionan al audio de Cratewave en PipeWire con WirePlumber. Pulsa `v` o `Esc`
para volver a la vista anterior.

La forma de onda inferior usa más filas cuando el terminal tiene espacio.
El cursor vertical marca la posición actual. Puedes hacer clic en cualquier
fila de la onda para saltar a ese punto de la pista.

Con `n` y `p`, Cratewave agrupa las pulsaciones durante 250 ms y carga la pista
de destino. En modo aleatorio, `p` recorre las últimas 512 pistas reproducidas
de la cola y `n` vuelve a avanzar por ese orden antes de elegir otra pista.
El historial se guarda con la sesión del servidor.

El espectro en vivo se incluye al compilar si `pkg-config` encuentra
`libpipewire-0.3`. Usa la salida nativa PipeWire de mpv (`MUSIC_AUDIO_OUTPUT=pipewire`
al arrancar el servidor si necesitas seleccionarla explícitamente).

## Quickshell

`Quickshell.Services.Mpris.Mpris.players` descubre el reproductor mientras el
servidor está activo. Selecciona el reproductor cuyo `dbusName` sea
`org.mpris.MediaPlayer2.music`. Los controles de `MprisPlayer` y su propiedad
`trackArtUrl` sirven para un widget de reproducción. También puedes probar los
controles con `playerctl --player=music`.

El socket de comandos vive en `$XDG_RUNTIME_DIR/music/control.sock`. Los comandos
aceptan una petición JSON terminada en salto de línea y devuelven una respuesta.
Para recibir actualizaciones, abre una conexión aparte y envía
`{"version":1,"command":{"type":"subscribe"}}` seguido de un salto de línea.
El servidor envía respuestas `state` como JSON por línea, con el estado
inicial, cambios del reproductor y una actualización al menos cada dos
segundos mientras la conexión esté activa. La TUI usa esta suscripción y
recurre a consultas periódicas si se conecta a un servidor anterior.
`cratewave status` imprime el estado en JSON y `cratewave --help` lista los comandos.
Para aplicar un EQ personalizado, envía
`{"version":1,"command":{"type":"equalizer","gains":[0,0,0,0,0]}}`.
Las ganancias en dB corresponden a 80, 250, 1000, 4000 y 12000 Hz.
El comando `effects` recibe `effects` con `reverb`, `space`, `echo`, `delay` y
`feedback`. Los campos omitidos usan su valor predeterminado.
`enqueue` incluye el campo opcional `enqueue` en la respuesta `ok`, con
los conteos `added` y `duplicates`.
El estado incluye `broken`, con el motivo de cada pista que falló, y `library`,
cuya `revision` cambia cuando hay etiquetas nuevas. El comando `library` devuelve
las etiquetas por páginas: envía `after` con la última ruta recibida mientras
`more` sea `true`.
Los comandos `copy_to_playlist` y `set_rating` reciben `path` con la ruta
de una pista de la cola. El primero recibe `name` con la playlist de destino.
El segundo recibe `rating` de 1 a 5 o `null` para quitar la puntuación.

## Releases

Las funcionalidades y correcciones entran a `main` por PR. Para publicar,
abre un PR dedicado, por ejemplo `Release v0.1.1`, con la nueva versión estable
en `crates/music/Cargo.toml`. Ejecuta `mise exec -- cargo check --workspace`
para actualizar `Cargo.lock` e inclúyelo en ese PR.

Al fusionar el PR, GitHub Actions detecta el aumento de versión en `main`,
ejecuta `mise run check` y empaqueta el binario en Arch Linux. Tras verificar
el archivo y su checksum, crea el tag `v<versión>` en el commit compilado y
publica el paquete con las notas que GitHub genera a partir de los PRs. Los
PRs que mantienen la versión ejecutan las comprobaciones de CI. Si falla la
publicación, vuelve a ejecutar el workflow original desde Actions.

`mise run package` permite verificar el paquete localmente en `dist/`. CI
también admite publicar mediante un tag explícito que coincida con la versión
de Cargo.
