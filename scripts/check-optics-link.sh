#!/bin/sh
# Report or assert the Optics and Portico link mode of a built Terse binary.
#
# Upstream `optics-build` supports both modes and picks per build:
#
#   OPTICS_STATIC=1   require the liboptics_*.a archives (fail if absent)
#   OPTICS_DYNAMIC=1  force the liboptics_*.so shared objects
#   static feature    request the archives (environment overrides it)
#   (none)            shared-preferred: shared objects if present, else
#                     archives on a static-only tree
#
# Terse's canonical manifest pins the static mode; linked dev worktrees
# override it with OPTICS_DYNAMIC=1 for fast iteration. This script inspects
# the actual ELF output instead of trusting the intent, and asserts whichever
# mode the caller requires.
#
# Usage:
#   scripts/check-optics-link.sh [--expect static|dynamic]
#                                [--allow-unverified-stripped]
#                                [path-to-binary]
#
# Without --expect it prints the detected mode and exits 0. With --expect it
# exits 1 when the binary does not match. With no path it inspects
# target/release/terse.
#
# A stripped binary loses its symbol table, so the embedded-symbol evidence is
# unavailable and the gate exits 1 for --expect static. Run it before `strip`
# (`strip --strip-debug` keeps the symbols) or pass
# --allow-unverified-stripped to accept the weaker evidence deliberately.
set -eu

expected=
binary=
want_expect=no
allow_unverified=no

for arg in "$@"; do
    if [ "$want_expect" = yes ]; then
        expected=$arg
        want_expect=no
        continue
    fi
    case "$arg" in
        --expect)
            want_expect=yes
            ;;
        --expect=*)
            expected=${arg#--expect=}
            ;;
        --allow-unverified-stripped)
            allow_unverified=yes
            ;;
        -h|--help)
            sed -n '2,29p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        -*)
            printf 'error: unknown option: %s\n' "$arg" >&2
            exit 2
            ;;
        *)
            binary=$arg
            ;;
    esac
done

if [ "$want_expect" = yes ]; then
    printf 'error: --expect needs an argument (static or dynamic)\n' >&2
    exit 2
fi

case "${expected:-auto}" in
    auto|static|dynamic) ;;
    *)
        printf 'error: --expect must be static or dynamic, got %s\n' "$expected" >&2
        exit 2
        ;;
esac

binary=${binary:-target/release/terse}

if [ ! -f "$binary" ]; then
    printf 'error: binary not found: %s\n' "$binary" >&2
    printf 'build it first: cargo build --release -p terse-app\n' >&2
    exit 1
fi

for tool in readelf nm; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf 'error: %s (binutils) is required\n' "$tool" >&2
        exit 1
    fi
done

dynamic_needed=$(readelf -d --wide "$binary" | grep -Eo 'lib(optics|portico)_[a-z_]*\.so[^]]*' || true)

# A static link has nothing to find at run time. Any runpath is suspect, and the
# ones that matter are those that would let a shared Optics module satisfy the
# load behind the gate's back: a directory that actually holds liboptics_*.so, or
# a path naming an Optics tree/prefix.
optics_rpath=
while IFS= read -r dir; do
    [ -n "$dir" ] || continue
    case "$dir" in
        *optics*|*portico*) optics_rpath="$optics_rpath$dir
" ;;
        *)
            if [ -d "$dir" ] && [ -n "$(find "$dir" -maxdepth 1 \( -name 'liboptics_*.so*' -o -name 'libportico_*.so*' \) -print -quit 2>/dev/null)" ]; then
                optics_rpath="$optics_rpath$dir
"
            fi
            ;;
    esac
done <<EOF
$(readelf -d --wide "$binary" \
    | grep -E '\((RPATH|RUNPATH)\)' \
    | sed 's/.*\[//; s/\].*//' \
    | tr ':' '\n')
EOF
optics_rpath=$(printf '%s' "$optics_rpath" | sed '/^$/d')

embedded=
if readelf -S "$binary" | grep -q '\.symtab'; then
    if nm --defined-only "$binary" 2>/dev/null | grep -q ' portico_app_run$' &&
       nm --defined-only "$binary" 2>/dev/null | grep -q ' optics_gfx_device_create$'; then
        embedded=yes
    fi
else
    if strings -a "$binary" 2>/dev/null | grep -q 'optics_' &&
       strings -a "$binary" 2>/dev/null | grep -q 'portico_'; then
        embedded=stripped
    fi
fi

if [ -n "$dynamic_needed" ]; then
    mode=dynamic
    for project in optics portico; do
        if ! printf '%s\n' "$dynamic_needed" | grep -q "lib${project}_"; then
            printf 'FAIL: %s lacks a dynamic dependency on %s\n' "$binary" "$project" >&2
            exit 1
        fi
    done
elif [ "$embedded" = yes ]; then
    mode=static
elif [ "$embedded" = stripped ]; then
    mode=static-unverified
else
    mode=unknown
fi

report() {
    printf '%s\n' "$@" >&2
}

case "$mode" in
    dynamic)
        if [ "$expected" = static ]; then
            report "FAIL: $binary dynamically links Optics:" \
                "$(printf '%s\n' "$dynamic_needed" | sed 's/^/  /')" \
                "Rebuild Optics with static archives (meson -Ddefault_library=both)," \
                "then build with OPTICS_STATIC=1 (or the static Cargo feature)."
            exit 1
        fi
        printf 'ok: %s links Optics and Portico dynamically: %s\n' \
            "$binary" "$(printf '%s' "$dynamic_needed" | tr '\n' ' ')"
        ;;
    static)
        if [ "$expected" = dynamic ]; then
            report "FAIL: $binary embeds Optics but --expect dynamic was requested"
            report "Rebuild with OPTICS_DYNAMIC=1, or drop the --expect flag."
            exit 1
        fi
        if [ -n "$optics_rpath" ]; then
            report "FAIL: $binary carries a graphics build-tree runpath:" \
                "$(printf '%s\n' "$optics_rpath" | sed 's/^/  /')"
            exit 1
        fi
        printf 'ok: %s embeds Optics and Portico without a graphics runpath\n' \
            "$binary"
        ;;
    static-unverified)
        if [ "$expected" = dynamic ]; then
            report "FAIL: $binary has no graphics library dependency but --expect dynamic was requested"
            exit 1
        fi
        if [ -n "$optics_rpath" ]; then
            report "FAIL: $binary carries a graphics build-tree runpath:" \
                "$(printf '%s\n' "$optics_rpath" | sed 's/^/  /')"
            exit 1
        fi
        if [ "$allow_unverified" = no ]; then
            report "FAIL: $binary is stripped, so the embedded Optics symbols cannot be" \
                "confirmed. Run this gate before \`strip\`, or pass" \
                "--allow-unverified-stripped to accept the weaker evidence" \
                "(no shared graphics libraries or graphics runpath, optics_* references present)."
            exit 1
        fi
        printf 'ok: %s has no graphics library dependency and no Optics runpath; the\n' "$binary"
        printf '    embedded-symbol probe is unavailable because the binary is stripped\n'
        ;;
    unknown)
        report "FAIL: $binary lacks evidence for both graphics frameworks."
        report "Check the Portico and Optics link settings."
        exit 1
        ;;
esac
