<p align="center"><img src="docs/images/icon.png" width="128" alt="Una gota de cristal que curva una barra de color"></p>
<h1 align="center">Smooth Glass</h1>
<p align="center">Una barra de tareas de cristal para Windows 11 que curva la luz que tiene detrás.</p>
<p align="center"><a href="https://github.com/smooth-glass/smooth-glass/releases/latest">Descargar</a> · <a href="README.md">English</a></p>

<p align="center"><a href="docs/video/smooth-glass-launch.mp4?raw=true"><img src="docs/images/launch.webp" width="100%" alt="El vídeo de lanzamiento: cristal sobre anillos de color y el panel principal que se abre desde la barra"></a><br>
<a href="docs/video/smooth-glass-launch.mp4?raw=true">Ver el vídeo de lanzamiento (30 segundos, en inglés y con sonido)</a></p>

> **Smooth Glass es una versión modificada de [Smooth](https://github.com/fursonek/smooth), de fursonek**, hecha a partir de su versión 0.6.0 en diciembre de
> 2026. No es una versión oficial: los autores de Smooth no han hecho estos cambios ni los avalan.

<p align="center"><img src="docs/images/bar-es.jpg" width="100%" alt="La barra"></p>
<p align="center"><img src="docs/images/home-es.jpg" width="29%" alt="El panel principal"> <img src="docs/images/quick-es.jpg" width="38%" alt="Los ajustes rápidos"> <img src="docs/images/start-es.jpg" width="31%" alt="Inicio"></p>

Las imágenes las dibuja el propio programa, con datos inventados. La interfaz del vídeo está recreada.

Sustituye la barra de tareas, el menú Inicio, Alt+Tab y los ajustes rápidos. Es un único programa nativo, escrito en Rust.

> **Estado: 0.1, beta.** Puede tener fallos. `smooth-glass.exe --try` lo abre junto a la barra de Windows sin cambiar nada: empieza por ahí.

## Qué cambia respecto a Smooth

Las animaciones son recreaciones dibujadas para esta página, con datos inventados.

- **Cristal que curva la luz.** El borde curva lo que hay detrás según la ley de Snell y separa sus colores.

  ![Un rayo de luz entra en el cristal; el rojo, el verde y el azul se curvan cada uno a su manera](docs/images/bend.gif)

- **Sin gris.** El cristal es transparente y toma los colores de la pantalla. El difuminado y el tinte se regulan en *Ajustes → Apariencia*.

  ![Una ventana clara pasa por detrás de la barra; el cristal se aclara y su texto se oscurece](docs/images/clear.gif)

- **Gotas de cristal** en deslizadores e interruptores, y un rebote elástico al abrir los paneles.

  ![Se arrastra el deslizador del difuminado y su mando se vuelve una gota de cristal transparente](docs/images/drops.gif)

- **Fondo en tiempo real** y **cristal alrededor de las ventanas**, los dos en pruebas y apagados de serie.

  ![Una ventana se mueve detrás de los ajustes rápidos y se ve a través del cristal](docs/images/live.gif)

- **La barra se aparta** con un botón y flota sobre las ventanas maximizadas.

  ![Un clic en el botón de la esquina aparta la barra y otro la devuelve](docs/images/aside.gif)

- **Luz nocturna con un clic**, modo de diagnóstico y textos en español de España.
- **Independiente.** Sus ajustes, sus actualizaciones y su instalación van aparte de los de Smooth.

![Los ajustes de Apariencia: difuminado, tinte y lo que está en pruebas](docs/images/appearance-es.jpg)

## Antes de instalarlo

- **El archivo no está firmado.** Windows puede avisar al abrirlo y algún antivirus puede desconfiar. Cada versión lleva un `SHA256SUMS.txt` para
  comprobarlo, y la compila GitHub a partir de este código.
- **No lo abras a la vez que Smooth.** Se pueden tener los dos instalados, pero ambos sustituyen la misma barra.
- **Gasta más que Smooth**, en memoria y en gráfica. Esta versión aún no se ha medido.
- Si algo va mal, `smooth-glass.exe --restore` devuelve la barra de Windows.

Los ajustes se guardan en `%LOCALAPPDATA%\Smooth Glass`. El resto de la documentación está [en inglés](README.md).

## Créditos y licencia

[fursonek](https://github.com/fursonek) y los colaboradores de [Smooth](https://github.com/fursonek/smooth);
[X1nDi](https://github.com/fursonek/smooth/pull/230), por la luz nocturna; y
[networkchannel](https://github.com/networkchannel/smooth-liquid-glass), por el rebote elástico. Software libre con licencia [GPL 3](LICENSE).

Proyecto independiente, sin relación con Microsoft ni con su aval. Windows es una marca de Microsoft.
