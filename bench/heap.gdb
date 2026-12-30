# From the repository root: gdb -nx -batch -x bench/heap.gdb target/debug/osso
# Run the actual heap with int.compare. Each print ends one operation.
set pagination off
set disable-randomization off
set startup-with-shell off
set print thread-events off
set $calls = 0
python counts = []
break osso_runtime::operations::order
commands
silent
set $calls = $calls + 1
continue
end
break osso_runtime::native::write_out
commands
silent
python counts.append(int(gdb.parse_and_eval('$calls')))
set $calls = 0
continue
end
set args eval '{ let mut h: heap::MinHeap<int> = heap::MinHeap {}; for i in 0..257 { h.push(257-i); print(i); } for i in 1..258 { assert(h.pop() == Some(i)); print(i); } assert(h.pop() == None); print(0); }'
run
python
assert int(gdb.parse_and_eval('$_exitcode')) == 0
# eval also prints the final unit value after the last explicit marker.
assert len(counts) == 516, len(counts)
assert counts.pop() == 0
for n, calls in enumerate(counts[:257]):
    # A new minimum must rise all the way to the root.
    assert calls == (n + 1).bit_length() - 1, ('push', n, calls)
for n, calls in zip(range(257, -1, -1), counts[257:]):
    depth = max(1, n - 1).bit_length() - 1
    assert calls <= 2 * depth, ('pop', n, calls)
print('Heap comparisons within bounds: 257 pushes, 258 pops')
end
