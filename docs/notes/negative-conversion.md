# Negative conversion

A camera scan of a film negative is a picture of transmittance:
high where the film is thin (the scene's shadows), low where it
is dense (the scene's highlights). The Negative section turns
that transmittance into a positive in linear working space, so
the tone tools after it see scene light, as they do for a
positive frame.

## Why density, not a flip

A plain `1 - x` flip leaves the orange mask in the numbers and
squashes the bright parts of the photo: the densest highlights
are crowded near zero in the scan and stay crowded near one
after the flip. Density inversion spreads each stop the same
distance apart, so the highlights keep their room. The film base
is the zero of density: subtracting it is the orange mask
removal, in density space, before anything else reads the
picture.

## The math

Per pixel, per channel, with `t` the scanned transmittance in
linear working space:

```text
density = -log10(max(t, FLOOR))
d = density - base_density + (balance + exposure) * DENSITY_PER_STOP
scene = 10^(d / GAMMA)
positive = (scene - scene_black) / (scene_white - scene_black)
```

`scene_black` and `scene_white` are `10^(black / GAMMA)` and
`10^(white / GAMMA)`, the black and white points read as scene
light. The positive is linear scene light: black maps to 0,
white to 1, and values past white pass through above 1.0,
unclipped, so the tone tools after the stage have highlights to
work with. Below black clamps at 0, since scene light cannot go
negative.

`GAMMA` is 0.6, a negative's gamma for color negative film: a
stop of scene light is about 0.18 of density, so
`DENSITY_PER_STOP` is `0.3 * GAMMA`, and the balance and the
exposure are scaled by it wherever they are used. One gamma for
all three channels in this phase; stock curves belong in density
space before this step, and arrive later.

The sign rule, fixed for the whole feature: density is high
where the scene was bright, and the positive rises with density.
Adding density brightens that channel in the positive, so a
positive balance brightens that channel and a positive exposure
brightens the picture. This is the opposite of the darkroom
printing direction, where adding filtration holds a channel
back, and the panel says so.

Clear film maps to black, not to white: it is unexposed film,
the darkest scene there is. The film base is the brightest
thing the scan can see, but it is not the white point of the
positive; the positive white point is the densest scene content.
A channel brighter than the base reads a negative density, which
is correct and is not clamped before the mapping.

The floor: transmittance at or below `FLOOR` (0.0001) reads as
density 4.0, the ceiling, not as infinity, and is counted, so a
scan too dense to read is visible in the statistics rather than
silent.

## The stage's place

The whole Lens stage runs before the Negative stage, and the
defringe after it, on the positive. Vignetting acts on film
transmittance, so correcting it after the inversion would be
wrong; distortion only moves pixels, so it is as correct before
as after, and keeping the whole stage together means the
dropper, the auto points, and the stage all read the same
picture at the same positions, with no mapping back through
distortion.

White balance stays where it was: the camera gains stay in
Prepare, the base is sampled after the move into the working
space, and the picture's white balance acts on the positive.
The conversion is CPU only in this phase; its GPU twin, checked
against this reference, is a later phase.

The stage runs for a raw and for a 16-bit or float picture, on
every purpose but a merge, which ends at the demosaic and never
reaches the working space. An 8-bit picture has too little
headroom for a clean conversion, so it skips with the reason
rather than converting badly. A slide with the section on adds
no stage: the list is the off list, step for step.

## The base, the points, and the defaults

The base is the clear film's, sampled with the dropper on the
picture the stage receives, or typed by hand, or the fallback:
a generic C-41 orange base for color, none for black and white.
The fallback is provisional: `[0.80, 0.50, 0.30]` in linear
working space, typical values for an orange base, not measured
from a named roll. The Portra 400 frame on hand (A7R09388) was
not used to measure it: its linear render's pipeline is
undocumented, and one roll's base is not a generic C-41 base —
base varies by stock, development, and the scan light. Replace
it with a base measured from a reference roll, in the working
space the conversion reads, and say which roll in the code
comment then. The dropper samples while the conversion is off,
so the clear film is there to read.

The black and white points are in density, per channel, shared
across the channels while the link is on, and always for black
and white film, which is neutral by construction: one base, one
balance, and one pair of points. While Auto is on, the points
are measured from the frame's histogram, the 0.1th and 99.9th
percentiles of density, after the base, the balance, and the
exposure: a stop of exposure moves the measured points by the
same density, so with Auto on it moves nothing visible. The
conversion exposure defaults to zero for every film type, for
the same reason.

## What else reads the positive

The masks are made on the positive: the masks' tap stands after
the conversion, and the mask base carries the section, so a
raster made from the negative is never reused for the positive.
The same-develop checks compare the full develop including the
Negative stage, so undoing a Negative step develops again, and
the history row names the Negative change instead of "No change".

## The level

The section is a feature level, not a schema bump: the schema
stays at 10, and the level is held whenever the section is on
and converting, even at its defaults, so a build without the
section reads the frame as a positive and never writes over the
section. A slide with the section on holds nothing: Slide adds
no stage, so an older build shows the identical picture. The
level's number is a named constant, handed out at merge.

## Out of scope

No roll measurement, no stock curves, no GPU twin: the section
converts one frame, neutrally, on the CPU. Those follow once
this is in.
