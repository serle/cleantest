#!/bin/sh
# Builds the two committed objects from programs.bpf.c with clang. No path of this machine is in them.
set -eu
cd "$(dirname "$0")"
include="/usr/include/$(uname -m)-linux-gnu"
build() { clang -O2 -g -target bpf -mcpu=v3 -I"$include" -ffile-prefix-map="$PWD"=. "$@" -c programs.bpf.c; }
build -o programs.bpf.o
build -DREFUSED -o refused.bpf.o
llvm-strip -g programs.bpf.o refused.bpf.o
