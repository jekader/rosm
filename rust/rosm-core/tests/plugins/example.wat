;; Example ROSM WASM plugin (ADR-031), written as WAT so the host tests
;; need no wasm32 target. See rust/gui/DESIGN.md, section Plugins, for the ABI.
;;
;; The module returns:
;;   - one Validator warning about node 7, and
;;   - one red marker at 52.5, 13.4.
;;
;; The packed result of a hook is (ptr << 32) | len. The metadata and result
;; buffers live in this module's data section; the input JSON is written by the
;; host at whatever pointer `alloc` returns (here a fixed scratch area at 512).
(module
  (import "env" "log" (func $log (param i32 i32 i32)))
  (memory (export "memory") 1 4)

  ;; plugin_id = "example" (1024, 7 bytes)
  (data (i32.const 1024) "example")
  ;; plugin_name = "Example plugin" (1031, 14 bytes)
  (data (i32.const 1031) "Example plugin")
  ;; plugin_description (1045, 56 bytes)
  (data (i32.const 1045) "Tiny example guest returning one warning and one marker.")
  ;; validate result: one finding (2048, 105 bytes)
  (data (i32.const 2048) "[{\"message\":\"Example plugin: add a name tag\",\"severity\":\"warning\",\"primitives\":[{\"type\":\"node\",\"id\":7}]}]")
  ;; map_overlays result: one marker (4096, 76 bytes)
  (data (i32.const 4096) "[{\"kind\":\"marker\",\"lat\":52.5,\"lon\":13.4,\"radius\":9,\"color\":[232,72,64,220]}]")
  ;; log text for validate (8192, 19 bytes)
  (data (i32.const 8192) "example: validating")

  ;; The host reserves the input buffer here. A real guest implements this with
  ;; its own allocator; the example only needs one fixed scratch area.
  (func (export "alloc") (param $len i32) (result i32)
    (i32.const 512))

  (func (export "plugin_id") (result i64)
    (i64.const 0x040000000007))

  (func (export "plugin_name") (result i64)
    (i64.const 0x04070000000E))

  (func (export "plugin_description") (result i64)
    (i64.const 0x041500000038))

  (func (export "validate") (param $ptr i32) (param $len i32) (result i64)
    ;; The host imports a bounded log call; the example shows it is wired up.
    (call $log (i32.const 1) (i32.const 8192) (i32.const 19))
    (i64.const 0x080000000069))

  (func (export "map_overlays") (param $ptr i32) (param $len i32) (result i64)
    (i64.const 0x10000000004C))

  ;; ABI v2 (ADR-032): one Buildings map mode and its event answers.
  ;; map_modes result (12288, 94 bytes)
  (data (i32.const 12288) "[{\"id\":\"buildings\",\"name\":\"Buildings\",\"icon\":\"buildings\",\"shortcut\":\"B\",\"cursor\":\"crosshair\"}]")
  ;; press result: one closed way with tags (16384, 198 bytes)
  (data (i32.const 16384) "{\"ops\":[{\"op\":\"add_way\",\"nodes\":[{\"lat\":52.5,\"lon\":13.4},{\"lat\":52.51,\"lon\":13.41},{\"lat\":52.5,\"lon\":13.4}],\"tags\":{\"building\":\"yes\",\"name\":\"WAT shed\"}}],\"status\":\"added a WAT shed\",\"consumed\":true}")
  ;; every other kind: no ops (20480, 26 bytes)
  (data (i32.const 20480) "{\"ops\":[],\"consumed\":true}")
  ;; escape result (24576, 61 bytes)
  (data (i32.const 24576) "{\"ops\":[],\"status\":\"left the Buildings mode\",\"consumed\":true}")

  (func (export "abi_version") (result i32)
    (i32.const 2))

  (func (export "map_modes") (result i64)
    (i64.const 0x30000000005E))

  (func (export "map_mode_event") (param $ptr i32) (param $len i32) (result i64)
    (local $kind i32)
    (local.set $kind (i32.load8_u (i32.add (local.get $ptr) (i32.const 9))))
    (if (result i64)
      (i32.eq (local.get $kind) (i32.const 112)) ;; 'p' = press
      (then (i64.const 0x4000000000C6))
      (else
        (if (result i64)
          (i32.eq (local.get $kind) (i32.const 101)) ;; 'e' = escape
          (then (i64.const 0x60000000003D))
          (else (i64.const 0x50000000001A))))))
)
