Sesión «{{title}}», duración {{duration}}{{part}}.
{{focus}}
Material:

<transcripcion>
{{transcript}}
</transcripcion>

<notas>
{{notes}}
</notas>

<cambios_de_pantalla>
{{changes}}
</cambios_de_pantalla>

Haz el mapa de esta parte de la grabación:

- `chapters`: tramos sobre un mismo tema, en orden, sin huecos ni solapes, con título corto y un resumen de una o dos frases.
- `moments`: lo que alguien querría encontrar después. Tipos: `action` (algo que se hace en pantalla: un clic, abrir algo, escribir), `setting` (una opción o un valor que se cambia), `decision`, `warning`, `tip`, `explanation`.
  - `t` es el instante exacto: cuando se hace la acción o se dicen las palabras clave («hacemos esto», «ponemos esta opción»). `start` y `end` delimitan el contexto.
  - `quote`: las palabras exactas de la transcripción dichas en `t` (de 2 a 8 palabras), o `null`.
  - `on_screen`: `true` si para entender el momento hay que ver la pantalla (por ejemplo, «hacemos esto» sin decir qué opción).
  - `title`: breve y concreto. `detail`: lo que se entiende por la transcripción y las notas.
