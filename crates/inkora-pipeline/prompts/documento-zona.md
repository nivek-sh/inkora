Grabación «{{title}}». Hay que copiar un documento que se muestra en pantalla: «{{output_title}}».

Lo que pidió el usuario:
<pedido>
{{output_instructions}}
</pedido>

Se adjuntan {{count}} capturas de distintos momentos de la grabación (imagen 1, imagen 2…). Para cada una, indica si se ve ese documento y, si se ve, el rectángulo que ocupa **solo el contenido del documento** (la página con su texto, títulos, tablas e imágenes).

Deja fuera del rectángulo todo lo que no es el documento: barras y menús del navegador o del programa, reglas, barras de herramientas, pestañas, paneles laterales, miniaturas de los participantes de una videollamada, controles de la reunión, la barra de tareas y el reloj.

Responde con:
- `frames`: una entrada por imagen, en orden. `image` es su número; `document` dice si se ve el documento; `x`, `y`, `w`, `h` son el borde izquierdo, el borde superior, el ancho y el alto del rectángulo en porcentaje de la imagen (0 a 100). Si no se ve el documento, pon `document: false` y ceros.
- `description`: en una frase, qué documento es y en qué programa se muestra.
