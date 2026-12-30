/* Where everything is in a program without a system. It is one piece in the memory and in the file, so whatever
   can start such a program only has to copy it. See `cns_bare.c`. */

ENTRY(cns_boot)

PHDRS {
    all PT_LOAD FLAGS(7);
    tls PT_TLS;
}

SECTIONS {
    . = 1M;
    cns_image = .;
    /* This has to be in the first 8 KB of the file. */
    .boot : { KEEP(*(.cns_boot)) } :all
    .text : { *(.text .text.*) } :all
    .rodata : { *(.rodata .rodata.*) } :all
    .gcc_except_table : { *(.gcc_except_table .gcc_except_table.*) } :all
    .data.rel.ro : { *(.data.rel.ro .data.rel.ro.*) } :all
    .got : { *(.got .got.plt .igot .igot.plt) } :all
    .iplt : { *(.plt .iplt) } :all
    /* Some programs have no relocations. */
    .rela.iplt : { *(.rela.iplt .rela.plt) } :all
    . = ALIGN(64);
    /* What each thread gets a copy of. The size is a multiple of what the largest part of it can be aligned to. */
    .tdata : { cns_thread_start = .; *(.tdata .tdata.*) cns_thread_filled = .; } :all :tls
    .tbss : { *(.tbss .tbss.*) . = ALIGN(64); } :all :tls
    cns_thread_size = ALIGN(ADDR(.tbss) + SIZEOF(.tbss) - cns_thread_start, 64);
    .data : { *(.data .data.*) } :all
    . = ALIGN(16);
    cns_image_filled = .;
    .bss : { *(.bss .bss.* COMMON) } :all
    . = ALIGN(4K);
    cns_image_end = .;

    /* Nobody goes through these, and what they need would come along. */
    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .init_array .init_array.* .fini_array .fini_array.* .ctors .dtors .comment
                    .note.* .preinit_array) }
}
