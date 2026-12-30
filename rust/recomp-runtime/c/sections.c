// Gives Rust the recompiler's table of sections, which is static. A game compiles this with its
// recompiled functions, as C23 (the table uses nullptr).
#include "recomp_overlays.inl"

const SectionTableEntry* recomp_sections(size_t* count, size_t* total) {
    *count = ARRLEN(section_table);
    *total = num_sections;
    return section_table;
}
