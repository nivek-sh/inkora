Sesión «{{title}}», duración {{duration}}.

Resultado pedido: «{{output_title}}».
<pedido>
{{output_instructions}}
</pedido>
{{focus}}
Material{{range}}:

<transcripcion>
{{transcript}}
</transcripcion>

<notas>
{{notes}}
</notas>

<momentos>
{{moments}}
</momentos>

<texto_en_pantalla>
{{screen}}
</texto_en_pantalla>

Escribe el resultado pedido como una lista de bloques en orden:

- `type`: `heading`, `paragraph`, `bullet`, `numbered`, `table`, `code` o `image`.
- `text`: el texto del bloque (Markdown simple: **negrita**, *cursiva*, `código`). Para `table`, una tabla Markdown con su fila de cabecera (`| A | B |`, `| --- | --- |`, `| 1 | 2 |`). Para `code`, el código tal cual, con sus saltos de línea y sin ```. Para `image`, el pie de la captura.
- `level`: 2 o 3 para títulos; `null` en los demás.
- `t`: el instante en que se basa el bloque, o `null`.
- `moment`: para `image`, el número del momento cuya captura va ahí; `null` en los demás.
- `language`: para `code`, su lenguaje (`html`, `css`, `javascript`, `sql`…); `null` en los demás.

Cómo ordenarlo para que se lea bien:
- No repitas el título del resultado: ya va arriba. Si ayuda, empieza con un párrafo breve que diga qué contiene.
- Secciones con `heading` de nivel 2 y, dentro, subsecciones de nivel 3. Cada sección empieza con su texto, no con una imagen.
- Las listas tienen al menos dos puntos seguidos. Si cada elemento lleva su captura (por ejemplo, una vista de una página), no hagas listas de un punto entre imágenes: usa un título de nivel 3 por elemento, un párrafo y su `image`.
- Datos con columnas (campos, valores, comparaciones): `table`.
- Código, HTML, SQL, configuración o comandos: `code`, un bloque por archivo o fragmento, nunca dentro de un `paragraph`.
- Cada `image` va justo después del texto que ilustra, con un pie que diga qué se ve.
