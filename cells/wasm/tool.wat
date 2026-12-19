;; A small agent tool in WebAssembly, run by the `wasm` cell's interpreter
;; (change `add-wasm-cell`). It reaches the world only through the four
;; functions the cell gives it under `rhizo`: `write` (standard output),
;; `read` (standard input), `yield` and `id` (the cell's process id).
;;
;; `run`: reads its request from standard input (the text at DEFAULT when
;; that is empty) and prints one line: its words, lines, longest word and
;; an FNV-1a digest of its words in lower case.
;;
;; `session`: state that must survive a fork and a suspend. It checks that
;; `write` and `read` refuse ranges outside its memory, then takes 1000
;; steps of a running digest (a global and a word of memory), prints
;; `ready` and yields (where a host forks, freezes or suspends it), takes
;; 1000 more and prints the state, then writes its id (read once: a resumed
;; cell may have another) into a global and into memory, yields three times
;; and checks both still hold it, not a sibling's.
(module
  (import "rhizo" "write" (func $write (param i32 i32) (result i32)))
  (import "rhizo" "read" (func $read (param i32 i32) (result i32)))
  (import "rhizo" "yield" (func $yield))
  (import "rhizo" "id" (func $id (result i32)))
  (memory (export "memory") 1)

  ;; Memory: the line being printed at 0 (up to 256 bytes), the session's
  ;; digest at 256 (the FNV-1a offset basis to start), its owner at 264,
  ;; text at 512, the default request at 1024, standard input from 8192.
  (data (i32.const 256) "\25\23\22\84\e4\9c\f2\cb")
  (data (i32.const 512) "words  lines  longest  digest ready\nstate own ok\n")
  (data (i32.const 1024)
    "Agents call tools. Each tool runs in a cell:\n"
    "forked from a template, suspended between turns,\n"
    "resumed on any machine. This tool counts words.\n")

  ;; Length of the line being printed.
  (global $out (mut i32) (i32.const 0))
  ;; Steps the session took.
  (global $steps (mut i32) (i32.const 0))
  ;; The id the session wrote last.
  (global $own (mut i32) (i32.const 0))

  (func $put (param $ptr i32) (param $len i32)
    (memory.copy (global.get $out) (local.get $ptr) (local.get $len))
    (global.set $out (i32.add (global.get $out) (local.get $len))))

  (func $put_byte (param $b i32)
    (i32.store8 (global.get $out) (local.get $b))
    (global.set $out (i32.add (global.get $out) (i32.const 1))))

  (func $put_dec (param $n i32)
    (if (i32.ge_u (local.get $n) (i32.const 10))
      (then (call $put_dec (i32.div_u (local.get $n) (i32.const 10)))))
    (call $put_byte (i32.add (i32.const 48) (i32.rem_u (local.get $n) (i32.const 10)))))

  (func $put_hex (param $v i64)
    (local $shift i32) (local $d i32)
    (local.set $shift (i32.const 60))
    (loop $digit
      (local.set $d (i32.wrap_i64 (i64.and
        (i64.shr_u (local.get $v) (i64.extend_i32_u (local.get $shift)))
        (i64.const 15))))
      (call $put_byte (i32.add (local.get $d)
        (select (i32.const 48) (i32.const 87) (i32.lt_u (local.get $d) (i32.const 10)))))
      (local.set $shift (i32.sub (local.get $shift) (i32.const 4)))
      (br_if $digit (i32.ge_s (local.get $shift) (i32.const 0)))))

  ;; Prints the line and starts the next.
  (func $flush
    (drop (call $write (i32.const 0) (global.get $out)))
    (global.set $out (i32.const 0)))

  ;; The answer for the `len` bytes at `ptr`.
  (func $answer (param $ptr i32) (param $len i32)
    (local $end i32) (local $b i32) (local $words i32) (local $lines i32)
    (local $run i32) (local $longest i32) (local $h i64)
    (local.set $end (i32.add (local.get $ptr) (local.get $len)))
    (local.set $h (i64.const 0xcbf29ce484222325))
    (block $done
      (loop $byte
        (br_if $done (i32.ge_u (local.get $ptr) (local.get $end)))
        (local.set $b (i32.load8_u (local.get $ptr)))
        (if (i32.eq (local.get $b) (i32.const 10))
          (then (local.set $lines (i32.add (local.get $lines) (i32.const 1)))))
        (if (i32.le_u (local.get $b) (i32.const 32))
          (then (local.set $run (i32.const 0)))
          (else
            (if (i32.eqz (local.get $run))
              (then (local.set $words (i32.add (local.get $words) (i32.const 1)))))
            (local.set $run (i32.add (local.get $run) (i32.const 1)))
            (if (i32.gt_u (local.get $run) (local.get $longest))
              (then (local.set $longest (local.get $run))))
            (if (i32.lt_u (i32.sub (local.get $b) (i32.const 65)) (i32.const 26))
              (then (local.set $b (i32.or (local.get $b) (i32.const 32)))))
            (local.set $h (i64.mul
              (i64.xor (local.get $h) (i64.extend_i32_u (local.get $b)))
              (i64.const 0x100000001b3)))))
        (local.set $ptr (i32.add (local.get $ptr) (i32.const 1)))
        (br $byte)))
    (call $put (i32.const 512) (i32.const 6))
    (call $put_dec (local.get $words))
    (call $put (i32.const 518) (i32.const 7))
    (call $put_dec (local.get $lines))
    (call $put (i32.const 525) (i32.const 9))
    (call $put_dec (local.get $longest))
    (call $put (i32.const 534) (i32.const 8))
    (call $put_hex (local.get $h))
    (call $put_byte (i32.const 10))
    (call $flush))

  (func (export "run")
    (local $len i32) (local $n i32)
    (block $eof
      (loop $more
        (local.set $n (call $read
          (i32.add (i32.const 8192) (local.get $len))
          (i32.sub (i32.const 57344) (local.get $len))))
        (br_if $eof (i32.le_s (local.get $n) (i32.const 0)))
        (local.set $len (i32.add (local.get $len) (local.get $n)))
        (br_if $more (i32.lt_u (local.get $len) (i32.const 57344)))))
    (if (i32.eqz (local.get $len))
      (then (call $answer (i32.const 1024) (i32.const 142)))
      (else (call $answer (i32.const 8192) (local.get $len)))))

  ;; Takes `n` (at least 1) more steps of the session's digest.
  (func $advance (param $n i32)
    (local $h i64)
    (local.set $h (i64.load (i32.const 256)))
    (loop $step
      (local.set $h (i64.mul
        (i64.xor (local.get $h) (i64.extend_i32_u (global.get $steps)))
        (i64.const 0x100000001b3)))
      (global.set $steps (i32.add (global.get $steps) (i32.const 1)))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br_if $step (local.get $n)))
    (i64.store (i32.const 256) (local.get $h)))

  (func (export "session")
    (local $me i32) (local $turns i32)
    ;; Ranges outside the memory are refused, never read or written.
    (if (i32.or
          (i32.ne (call $write (i32.const 65535) (i32.const 2)) (i32.const -14))
          (i32.ne (call $read (i32.const -1) (i32.const 1)) (i32.const -14)))
      (then (unreachable)))
    (call $advance (i32.const 1000))
    (call $put (i32.const 542) (i32.const 6))
    (call $flush)
    (call $yield)
    (call $advance (i32.const 1000))
    (call $put (i32.const 548) (i32.const 6))
    (call $put_dec (global.get $steps))
    (call $put (i32.const 534) (i32.const 8))
    (call $put_hex (i64.load (i32.const 256)))
    (call $put_byte (i32.const 10))
    (call $flush)
    (local.set $me (call $id))
    (global.set $own (local.get $me))
    (i32.store (i32.const 264) (local.get $me))
    (local.set $turns (i32.const 3))
    (loop $turn
      (call $yield)
      (local.set $turns (i32.sub (local.get $turns) (i32.const 1)))
      (br_if $turn (local.get $turns)))
    (if (i32.or
          (i32.ne (global.get $own) (local.get $me))
          (i32.ne (i32.load (i32.const 264)) (local.get $me)))
      (then (unreachable)))
    (call $put (i32.const 554) (i32.const 7))
    (call $flush)))
