# music

Reproductor de archivos locales para Linux. La primera apertura inicia un servidor
por usuario y las siguientes se conectan a la misma sesión. Puedes cerrar la TUI
con `q` y la reproducción continúa.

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
mise exec -- cargo run -p music -- --help
```

El workspace fija el toolchain de Rust en `mise.toml`. El formato de Rust usa
dos espacios. Los adaptadores nativos están en `crates/music/native`.

## Uso

Estos ejemplos usan el binario resultante en el PATH. Durante el desarrollo
también puedes usar `mise exec -- cargo run -p music --` seguido de los mismos
argumentos.

```sh
music
music play ~/Music/tema.opus
music enqueue ~/Music/otro.mp3 ~/Music/video.avi
music playlist save favoritos
music playlist load favoritos
music filter bass
music status
music shutdown
```

AVI y otros contenedores de video se abren en modo audio. La cola, las listas
guardadas, el volumen, el EQ y la posición se guardan en el directorio de estado
XDG. Al volver a arrancar el servidor, la pista guardada se abre en pausa.

La TUI adapta el diseño al ancho de la terminal. `a` agrega archivos, `s`
guarda la cola como playlist, `Tab` cambia entre cola y playlists, `J/K`
mueve la entrada seleccionada y `/` filtra la cola mientras escribes.
`Enter` conserva el filtro y `Esc` lo cancela o lo borra. Pulsa `?` para ver
los atajos. Las flechas izquierda y derecha saltan cinco segundos, y un clic
en la forma de onda salta a ese punto de la pista. Las portadas se buscan en
las etiquetas del archivo y junto a él, por ejemplo en `cover.jpg` o
`folder.png`.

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
`music status` imprime el estado en JSON y `music --help` lista los comandos.
