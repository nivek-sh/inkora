Sesión «{{title}}», duración {{duration}}.
{{focus}}
Momentos de la grabación (número, instante, tipo, título, detalle y lo que se vio en pantalla):

<momentos>
{{moments}}
</momentos>

<transcripcion>
{{transcript}}
</transcripcion>

<notas>
{{notes}}
</notas>

Escribe una guía paso a paso para que alguien repita lo que se hace en la grabación sin verla:

- `title` e `intro`: qué se consigue con la guía y qué hace falta antes de empezar.
- `steps`: en orden. Cada paso tiene el número de `moment` en el que se basa (o `null`), su instante `t`, un `title` corto y una `instruction` imperativa que nombra el control y el valor exactos que se vieron en pantalla (`element`, `value`). Si la pantalla no dejó ver qué opción se eligió, dilo en vez de suponerlo.
- `notes`: advertencias o consejos que se mencionan, con su instante.
