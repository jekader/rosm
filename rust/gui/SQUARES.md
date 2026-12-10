# Live-window squares and the red "0" (2026-12-10)

Owner report: nested grey rounded rectangles in the upper-left half of the map
canvas plus a large red "0" on the right, over `bug.osm` at z16. The
coordinator reproduced it in a live window (xwd capture), saw it disappear
with the Minimal style and with `grid_visible=false`, and saw it come back
after zooming.

## What was tried here

- Headless `--screenshot` after a scripted zoom cycle (`view … 14`, three
  zoom-ins, three zoom-outs, final `view … 16`) at 1000x700 and 1920x1080,
  compared against a fresh `view … 16` render. The canvas is painted once at
  the final view in a headless run, so there is no previous frame to leave
  stale pixels; the captures only differ in the status-bar text. This cannot
  reproduce a live-window artifact.
- Live capture is possible (`DISPLAY=:0`, `xwd` exists) but there is no input
  tool to drive the zoom in a running window (`xdotool` and friends are not
  installed), so the zoom trigger cannot be scripted in this worker.
- Every paint-path cache was audited: `MapCache` (keyed by editor revision
  and projection; it stores projected world coordinates and its
  `relation_areas` are rebuilt on revision), `StyleCache` (see below),
  `RING_FILL` (scratch buffers only, no results), and the label path (no
  label cache exists).

## Found and fixed

`StyleCache` stored the zoom as `zoom.round() as i32`, but the cached `Style`
holds screen-space output (line widths, font sizes). Zooming from 12.4 to
12.6 kept the old style, so widths and label font sizes could stay at the
previous zoom's values - exactly the "same size while zooming" symptom. The
key is now the exact `f64` zoom bits; any zoom change drops the cache. A test
fills the cache at one zoom and checks that the next zoom re-evaluates to the
same style as a fresh cache, and `MapCache` has a test that its world-space
geometry does not depend on the view zoom.

## Not claimed fixed

The nested rectangles and the red "0" were not reproduced or identified in
this worker, so this is not closed. The remaining candidates are the fixed
screen-size node/icon markers (`paint_icon_marker`, rounded 14/11 px rects)
and a MapCSS `label()` text drawn at the 40 px clamp; both are style-driven
and consistent with the Minimal-style and zoom dependence. A live capture
with a zoom-capable input tool, or the owner's minimal reproducer, is needed
to identify the source.
