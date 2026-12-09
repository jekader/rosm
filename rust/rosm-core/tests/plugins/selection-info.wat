;; Example ROSM WASM plugin: selection / viewport information overlay.
;; Written as WAT so the host tests need no wasm32 target. See
;; rust/gui/DESIGN.md, section Plugins, for the ABI.
;;
;; This guest demonstrates the richer read-only input. The host JSON prologue
;; is fixed width, so no JSON parser is needed:
;;
;;   byte 20: `selection_active`, `0` or `1`
;;   byte 40: `viewport_active`, `0` or `1`
;;
;; A non-empty selection wins and paints "Selection active"; otherwise a
;; viewport paints "Viewport received"; with neither, the guest returns 0.
;; The packed result of a hook is (ptr << 32) | len.
(module
  (memory (export "memory") 1 4)

  ;; metadata
  (data (i32.const 512) "selection-info")
  (data (i32.const 530) "Selection info")
  (data (i32.const 548) "Example guest: a text overlay when the selection or viewport is present.")

  ;; text overlays
  (data (i32.const 2048) "[{\"kind\":\"text\",\"lat\":52.5,\"lon\":13.4,\"text\":\"Selection active\",\"size\":12,\"color\":[20,110,190,255]}]")
  (data (i32.const 2200) "[{\"kind\":\"text\",\"lat\":52.5,\"lon\":13.4,\"text\":\"Viewport received\",\"size\":12,\"color\":[20,140,90,255]}]")

  ;; The host reserves the input buffer here; a real guest implements a heap.
  (func (export "alloc") (param $len i32) (result i32)
    (i32.const 4096))

  (func (export "plugin_id") (result i64)
    (i64.const 0x000002000000000E))

  (func (export "plugin_name") (result i64)
    (i64.const 0x000002120000000E))

  (func (export "plugin_description") (result i64)
    (i64.const 0x0000022400000048))

  (func (export "validate") (param $ptr i32) (param $len i32) (result i64)
    ;; This guest only paints; it reports no validator findings.
    (i64.const 0))

  (func (export "map_overlays") (param $ptr i32) (param $len i32) (result i64)
    ;; selection_active != '0'
    (if (i32.ne (i32.load8_u (i32.add (local.get $ptr) (i32.const 20)))
                (i32.const 48))
      (then (return (i64.const 0x0000080000000064))))
    ;; viewport_active != '0'
    (if (i32.ne (i32.load8_u (i32.add (local.get $ptr) (i32.const 40)))
                (i32.const 48))
      (then (return (i64.const 0x0000089800000064))))
    (i64.const 0)))
