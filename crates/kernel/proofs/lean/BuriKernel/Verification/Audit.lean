import BuriKernel

/-!
# Axiom Audit for `buri-kernel` Proofs

Run `lake env lean BuriKernel/Verification/Audit.lean` and inspect the output
to verify that every exported theorem depends only on Lean's standard axioms
(`propext`, `Classical.choice`, `Quot.sound`) — never `sorryAx`.
-/

-- Exhaustiveness kernel
#print axioms BuriKernel.Verification.Exhaustiveness.plainly_covered_finite_sound
#print axioms BuriKernel.Verification.Exhaustiveness.specialize_row_sound
#print axioms BuriKernel.Verification.Exhaustiveness.specialize_matrix_sound
#print axioms BuriKernel.Verification.Exhaustiveness.default_row_sound
#print axioms BuriKernel.Verification.Exhaustiveness.default_matrix_sound
#print axioms BuriKernel.Verification.Exhaustiveness.single_column_matrix_spec
#print axioms BuriKernel.Verification.Exhaustiveness.expand_top_disjuncts_sound
#print axioms BuriKernel.Verification.Exhaustiveness.is_useful_false_implies_covered
#print axioms BuriKernel.Verification.Exhaustiveness.is_exhaustive_sound

-- Type-certificate, purity, and post-monomorphization kernel
#print axioms BuriKernel.Verification.Cert.int_fits_kind_iff_in_range
#print axioms BuriKernel.Verification.Cert.prim_binop_result_sound
#print axioms BuriKernel.Verification.Cert.prim_unop_result_sound
#print axioms BuriKernel.Verification.Cert.is_concrete_ty_sound
#print axioms BuriKernel.Verification.Cert.ty_may_carry_effect_sound
#print axioms BuriKernel.Verification.Cert.check_lambda_captures_sound
#print axioms BuriKernel.Verification.Cert.check_call_signature_sound
#print axioms BuriKernel.Verification.Cert.check_loop_continue_sound
#print axioms BuriKernel.Verification.Cert.coreTyPool_push_preserves_wf
#print axioms BuriKernel.Verification.Cert.coreExprPool_push_preserves_wf
#print axioms BuriKernel.Verification.Cert.all_concrete_tys_sound
#print axioms BuriKernel.Verification.Cert.any_may_carry_effect_sound
#print axioms BuriKernel.Verification.Cert.concrete_check_sound
#print axioms BuriKernel.Verification.Cert.check_core_expr_sound
#print axioms BuriKernel.Verification.Cert.check_expr_list_sound
#print axioms BuriKernel.Verification.Cert.check_same_ty_list_sound
#print axioms BuriKernel.Verification.Cert.core_weaken
#print axioms BuriKernel.Verification.Cert.core_subst_closed_preserves_type
#print axioms BuriKernel.Verification.Cert.core_progress
#print axioms BuriKernel.Verification.Cert.core_preservation
#print axioms BuriKernel.Verification.Cert.checked_never_stuck

-- Decision-tree grouping kernel
#print axioms BuriKernel.Verification.Decision.validate_heads_sound
#print axioms BuriKernel.Verification.Decision.check_collapse_column_sound
#print axioms BuriKernel.Verification.Decision.valid_group_plan_preserves_first_match_wins
#print axioms BuriKernel.Verification.Decision.find_group_sound
#print axioms BuriKernel.Verification.Decision.all_groups_total_sound
#print axioms BuriKernel.Verification.Decision.verify_group_plan_sound
#print axioms BuriKernel.Verification.Decision.plan_groups_sound

-- SSA IR ownership / RC verifier kernel
#print axioms BuriKernel.Verification.RcIr.all_owned_released_sound
#print axioms BuriKernel.Verification.RcIr.states_equal_sound
#print axioms BuriKernel.Verification.RcIr.step_rc_op_sound
#print axioms BuriKernel.Verification.RcIr.check_rc_term_sound
#print axioms BuriKernel.Verification.RcIr.verify_rc_block_sound
#print axioms BuriKernel.Verification.RcIr.heap_safe_of_step_rc_op

-- Value-layout and RC-header bit-packing kernel
#print axioms BuriKernel.Verification.Layout.align_up_zero_identity
#print axioms BuriKernel.Verification.Layout.align_up_sound
#print axioms BuriKernel.Verification.Layout.tagged_enum_layout_sound
#print axioms BuriKernel.Verification.Layout.record_layout_sound
#print axioms BuriKernel.Verification.Layout.cap_pack_roundtrip
#print axioms BuriKernel.Verification.Layout.rc_immortal_fixed_point
#print axioms BuriKernel.Verification.Layout.rc_dec_step_sound

-- LLVM function-attribute inference kernel
#print axioms BuriKernel.Verification.LlvmAttrs.opaque_or_effectful_or_rc_counts_is_everything
#print axioms BuriKernel.Verification.LlvmAttrs.speculatable_implies_pure_total_and_readnone
#print axioms BuriKernel.Verification.LlvmAttrs.willreturn_implies_pure_nonaborting_nondiverging
#print axioms BuriKernel.Verification.LlvmAttrs.writes_args_or_sret_preserves_argmem_write
#print axioms BuriKernel.Verification.LlvmAttrs.allocating_sets_inaccessible_errno_other
#print axioms BuriKernel.Verification.LlvmAttrs.indirect_param_sets_far_access
#print axioms BuriKernel.Verification.LlvmAttrs.compute_raw_memory_effects_monotone

-- ARM64 instruction encoders, branch patchers, and runtime allocator size classes
#print axioms BuriKernel.Verification.AsmArm64.encode_mov_halfword_roundtrip
#print axioms BuriKernel.Verification.AsmArm64.encode_add_imm_roundtrip
#print axioms BuriKernel.Verification.AsmArm64.encode_sub_imm_roundtrip
#print axioms BuriKernel.Verification.AsmArm64.encode_and_ones_roundtrip
#print axioms BuriKernel.Verification.AsmArm64.encode_ldur_below_roundtrip
#print axioms BuriKernel.Verification.AsmArm64.encode_str_uimm8_roundtrip
#print axioms BuriKernel.Verification.AsmArm64.encode_ldr_uimm8_roundtrip
#print axioms BuriKernel.Verification.AsmArm64.patch_cond19_preserves_opcode_and_reg
#print axioms BuriKernel.Verification.AsmArm64.patch_uncond26_preserves_opcode
#print axioms BuriKernel.Verification.AsmArm64.allocator_size_class_out_of_range
#print axioms BuriKernel.Verification.AsmArm64.allocator_size_class_sound

-- Constant integer evaluation kernel
#print axioms BuriKernel.Verification.Consteval.int_fits_i128_sound
#print axioms BuriKernel.Verification.Consteval.eval_int_binop_sound
#print axioms BuriKernel.Verification.Consteval.eval_int_unop_sound
#print axioms BuriKernel.Verification.Consteval.eval_int_cmp_sound

-- JS-FFI crossing rules kernel
#print axioms BuriKernel.Verification.Crossing.classify_prim_sound
#print axioms BuriKernel.Verification.Crossing.option_payload_allowed_sound
#print axioms BuriKernel.Verification.Crossing.result_crossing_allowed_sound

-- Graph, dominator, reachability, and Horn-clause inhabitation kernel
#print axioms BuriKernel.Verification.Graph.dom_interval_contains_sound
#print axioms BuriKernel.Verification.Graph.dom_interval_partial_order
#print axioms BuriKernel.Verification.Graph.chk_intersect_finds_common_ancestor
#print axioms BuriKernel.Verification.Graph.mark_bool_slot_sound
#print axioms BuriKernel.Verification.Graph.mark_edge_range_sound
#print axioms BuriKernel.Verification.Graph.reach_step_sound
#print axioms BuriKernel.Verification.Graph.reach_from_sound
#print axioms BuriKernel.Verification.Graph.all_deps_inhabited_sound
#print axioms BuriKernel.Verification.Graph.inhabitation_step_sound
#print axioms BuriKernel.Verification.Graph.inhabitation_fixpoint_sound
#print axioms BuriKernel.Verification.Graph.all_succs_peeled_sound
#print axioms BuriKernel.Verification.Graph.peel_cycle_step_sound
#print axioms BuriKernel.Verification.Graph.reaches_a_cycle_csr_iff

-- SHA-256 bit-mixing, padding, framing, and action-key validation kernel
#print axioms BuriKernel.Verification.Hashing.is_ascii_hex_byte_sound
#print axioms BuriKernel.Verification.Hashing.is_valid_action_key_sound
#print axioms BuriKernel.Verification.Hashing.sha256_ch_selects_bit
#print axioms BuriKernel.Verification.Hashing.sha256_maj_symmetric
#print axioms BuriKernel.Verification.Hashing.sha256_big_sigma0_sound
#print axioms BuriKernel.Verification.Hashing.sha256_big_sigma1_sound
#print axioms BuriKernel.Verification.Hashing.sha256_small_sigma0_sound
#print axioms BuriKernel.Verification.Hashing.sha256_small_sigma1_sound
#print axioms BuriKernel.Verification.Hashing.sha256_sigmas_xor_linear
#print axioms BuriKernel.Verification.Hashing.sha256_pad_zero_count_sound
#print axioms BuriKernel.Verification.Hashing.encode_decode_u64_le_roundtrip
#print axioms BuriKernel.Verification.Hashing.framed_field_prefix_free_injective

-- Shortcut-fusion combinator admissibility and rewrite semantics kernel
#print axioms BuriKernel.Verification.Fuse.step_arg_index_sound
#print axioms BuriKernel.Verification.Fuse.can_fuse_pair_sound
#print axioms BuriKernel.Verification.Fuse.fuse_map_map_semantics
#print axioms BuriKernel.Verification.Fuse.fuse_filter_filter_semantics
#print axioms BuriKernel.Verification.Fuse.fuse_fold_map_and_filter_semantics
#print axioms BuriKernel.Verification.Fuse.fuse_length_filter_eq_count

-- Inlining local-id shift and RC reference-counting lattice kernel
#print axioms BuriKernel.Verification.Inline.shift_local_id_sound
#print axioms BuriKernel.Verification.Inline.shift_local_id_injective
#print axioms BuriKernel.Verification.Inline.join_counted_pair_lattice_laws
#print axioms BuriKernel.Verification.Inline.join_counted_sound
#print axioms BuriKernel.Verification.Inline.join_counted_monotone

-- LEB128 varint and ZigZag integer codecs kernel
#print axioms BuriKernel.Verification.Codecs.zigzag_i64_encode_decode_roundtrip
#print axioms BuriKernel.Verification.Codecs.zigzag_i64_decode_encode_roundtrip
#print axioms BuriKernel.Verification.Codecs.decode_leb128_u64_single_byte_prefix_free
#print axioms BuriKernel.Verification.Codecs.decode_leb128_u64_two_byte_prefix_free
#print axioms BuriKernel.Verification.Codecs.decode_leb128_u64_rejects_overflow_10th_byte
#print axioms BuriKernel.Verification.Codecs.encode_decode_leb128_u64_roundtrip
#print axioms BuriKernel.Verification.Codecs.encode_decode_leb128_u64_direct

-- JS identifier mangler and strict-mode reserved-word kernel
#print axioms BuriKernel.Verification.JsMangle.ident_byte_sound
#print axioms BuriKernel.Verification.JsMangle.first_alphabet_roundtrip_and_valid
#print axioms BuriKernel.Verification.JsMangle.rest_alphabet_roundtrip_and_valid
#print axioms BuriKernel.Verification.JsMangle.short_name_bytes_valid_js_ident
#print axioms BuriKernel.Verification.JsMangle.short_name_decode_roundtrip
#print axioms BuriKernel.Verification.JsMangle.js_reserved_blocks_strict_mode_keywords

-- Mutual tail-call shared-slot assignment kernel
#print axioms BuriKernel.Verification.TailCalls.find_unused_type_match_sound
#print axioms BuriKernel.Verification.TailCalls.match_existing_prefix_sound
#print axioms BuriKernel.Verification.TailCalls.match_member_slots_sound

-- Repository-relative path guard kernel
#print axioms BuriKernel.Verification.PathGuard.is_forbidden_path_byte_sound
#print axioms BuriKernel.Verification.PathGuard.has_forbidden_path_bytes_sound
#print axioms BuriKernel.Verification.PathGuard.is_safe_relative_path_sound
#print axioms BuriKernel.Verification.PathGuard.is_safe_relative_path_never_escapes_root
#print axioms BuriKernel.Verification.PathGuard.is_backslash_or_nul_sound
#print axioms BuriKernel.Verification.PathGuard.has_backslash_or_nul_sound
#print axioms BuriKernel.Verification.PathGuard.is_safe_posix_relative_path_sound
#print axioms BuriKernel.Verification.PathGuard.is_safe_posix_relative_path_never_escapes_root

-- Open-addressing table capacity and bounded probing kernel
#print axioms BuriKernel.Verification.OpenTable.table_capacity_has_spare_slot
#print axioms BuriKernel.Verification.OpenTable.probe_slot_terminates_and_in_bounds

-- JSON nesting-depth guard and SWAR escape-mask kernel
#print axioms BuriKernel.Verification.Json.enter_container_bounded
#print axioms BuriKernel.Verification.Json.quote_or_escape_swar_sound
#print axioms BuriKernel.Verification.Json.quote_or_escape_mask_swar_sound

-- JS identifier-byte & string-escaping kernel
#print axioms BuriKernel.Verification.JsEscape.is_js_ident_byte_sound
#print axioms BuriKernel.Verification.JsEscape.escape_js_string_into_safe
#print axioms BuriKernel.Verification.JsEscape.escape_js_string_safe

-- SVG icon tag & attribute allowlist kernel
#print axioms BuriKernel.Verification.SvgAllowlist.is_allowed_svg_tag_sound
#print axioms BuriKernel.Verification.SvgAllowlist.is_allowed_svg_attr_sound

-- Local HTTP dev-server path sanitization kernel
#print axioms BuriKernel.Verification.HttpServe.validate_decoded_path_sound
#print axioms BuriKernel.Verification.HttpServe.sanitize_serve_path_no_traversal_or_nul

-- LSP framing and protocol lifecycle kernel
#print axioms BuriKernel.Verification.LspFraming.combine_content_length_sound
#print axioms BuriKernel.Verification.LspFraming.lifecycle_exit_orderly_iff_shutdown

-- Package visibility/pattern and workspace reachability policy kernel
#print axioms BuriKernel.Verification.Policy.pattern_matches_exact_sound
#print axioms BuriKernel.Verification.Policy.package_prefix_matches_sound
#print axioms BuriKernel.Verification.Policy.pattern_matches_recursive_coherent
#print axioms BuriKernel.Verification.Policy.check_pkg_reach_app_isolation

-- CLI argument, build-mode, passthrough, watch, and jobs policy kernel
#print axioms BuriKernel.Verification.CliArgs.validate_build_mode_mutually_exclusive
#print axioms BuriKernel.Verification.CliArgs.allows_passthrough_only_run_or_test
#print axioms BuriKernel.Verification.CliArgs.validate_watch_mode_sound
#print axioms BuriKernel.Verification.CliArgs.validate_jobs_nonzero

-- ELF64 linker math and relocation bitfield kernel
#print axioms BuriKernel.Verification.Elf64.fits_signed_sound
#print axioms BuriKernel.Verification.Elf64.fits_unsigned_sound
#print axioms BuriKernel.Verification.Elf64.align_up_sound
#print axioms BuriKernel.Verification.Elf64.patch_adr_imm21_sound

-- ARM64 Mach-O linker stub, pageoff12, and chained-fixup kernel
#print axioms BuriKernel.Verification.MachoArm64.encode_adrp_ldr_br_stub_sound
#print axioms BuriKernel.Verification.MachoArm64.encode_pageoff12_sound
#print axioms BuriKernel.Verification.MachoArm64.encode_chained_bind_64_sound
#print axioms BuriKernel.Verification.MachoArm64.encode_chained_rebase_64_sound

-- IPC wire framing and resident-linker NUL-rejection kernel
#print axioms BuriKernel.Verification.IpcWire.validate_resident_field_no_nul
#print axioms BuriKernel.Verification.IpcWire.asked_header_roundtrip
#print axioms BuriKernel.Verification.IpcWire.told_roundtrip
#print axioms BuriKernel.Verification.IpcWire.asked_header_valid_fd_mask
#print axioms BuriKernel.Verification.IpcWire.fd_mask_from_count_valid

-- Executable-identity Mach-O UUID and ELF GNU build-id parser kernel
#print axioms BuriKernel.Verification.ExeIdentity.parse_gnu_build_id_span_with_in_bounds
#print axioms BuriKernel.Verification.ExeIdentity.parse_gnu_build_id_span_in_bounds
#print axioms BuriKernel.Verification.ExeIdentity.parse_macho_uuid_span_in_bounds

-- Runtime HTTP framing, response-splitting, and chunk-CRLF kernel
#print axioms BuriKernel.Verification.PureHttp.is_safe_header_bytes_sound
#print axioms BuriKernel.Verification.PureHttp.is_forbidden_response_header_case_insensitive
#print axioms BuriKernel.Verification.PureHttp.combine_http_content_length_sound
#print axioms BuriKernel.Verification.PureHttp.validate_framing_exclusivity_sound
#print axioms BuriKernel.Verification.PureHttp.verify_chunk_crlf_sound

-- Runtime DEFLATE inflate cap and LZ77 back-reference kernel
#print axioms BuriKernel.Verification.PureInflate.can_append_within_cap_sound
#print axioms BuriKernel.Verification.PureInflate.validate_lz77_copy_sound

-- Shared pure Ryū exponent & table-bounds kernel (cli/runtime/pure_ryu.rs)
#print axioms BuriKernel.Verification.PureRyu.ryu_inv_table_in_bounds
#print axioms BuriKernel.Verification.PureRyu.ryu_fwd_table_in_bounds
#print axioms BuriKernel.Verification.PureRyu.ieee_f64_e2_in_table_bounds
#print axioms BuriKernel.Verification.PureRyu.ryu_table_lookup_in_bounds

-- Lock-free signal/PID handoff state machine kernel (cli/src/commands/run.rs::stopping)
#print axioms BuriKernel.Verification.ProcessSignal.process_signal_never_signals_pid_zero
#print axioms BuriKernel.Verification.ProcessSignal.process_signal_spawn_pid_zero_guard
#print axioms BuriKernel.Verification.ProcessSignal.process_signal_exactly_once_delivery
#print axioms BuriKernel.Verification.ProcessSignal.wait_exit_code_sound

-- x86-64 REX/ModRM/rel32 and checked ARM64 branch encoder kernel (P0-05)
#print axioms BuriKernel.Verification.AsmX8664.encode_rex_modrm_recovers_regs
#print axioms BuriKernel.Verification.AsmX8664.encode_rel32_roundtrip
#print axioms BuriKernel.Verification.AsmX8664.encode_arm64_bl_roundtrip
#print axioms BuriKernel.Verification.AsmX8664.encode_arm64_cbz_cbnz_roundtrip

-- Stencil ARM64 & x86-64 bitfield patcher kernel (P0-11)
#print axioms BuriKernel.Verification.StencilPatch.lo12_word_preserves_opcode_and_recovers_offset
#print axioms BuriKernel.Verification.StencilPatch.patch_arm64_add_lo12_preserves_opcode_and_recovers_offset
#print axioms BuriKernel.Verification.StencilPatch.patch_arm64_movz_preserves_opcode
#print axioms BuriKernel.Verification.StencilPatch.patch_arm64_movk_hi16_preserves_opcode
#print axioms BuriKernel.Verification.StencilPatch.patch_x86_rel32_at_sound
#print axioms BuriKernel.Verification.StencilPatch.patch_x86_imm64_at_recovers_reg_and_imm32

-- Stencil region tagged-handle, power-of-two alignment, and rebase kernel
#print axioms BuriKernel.Verification.RegionMath.pool_zero_raw_handles_disjoint
#print axioms BuriKernel.Verification.RegionMath.handle_encode_decode_roundtrip
#print axioms BuriKernel.Verification.RegionMath.align_up_pow2_sound
#print axioms BuriKernel.Verification.RegionMath.rebase_offset_in_bounds

-- Stencil ABI hole-slot code bijection, register/stack classification, and scratch-slot offset kernel
#print axioms BuriKernel.Verification.StencilAbi.hole_name_code_bijection
#print axioms BuriKernel.Verification.StencilAbi.classify_arg_slot_sound
#print axioms BuriKernel.Verification.StencilAbi.rt_slot_offset_sound

-- Stencil object encoding, table-bounds, and Mach-O command-step kernel
#print axioms BuriKernel.Verification.StencilObject.encode_macho_reloc_info_disjoint_fields
#print axioms BuriKernel.Verification.StencilObject.fits_macho_addend_sound
#print axioms BuriKernel.Verification.StencilObject.encode_elf64_rela_info_disjoint
#print axioms BuriKernel.Verification.StencilObject.checked_table_span_in_bounds
#print axioms BuriKernel.Verification.StencilObject.checked_macho_cmd_step_progress

-- Stencil library cursor, imm12 fit-predicate, and linear-probe kernel
#print axioms BuriKernel.Verification.StencilCodec.cursor_take_span_in_bounds
#print axioms BuriKernel.Verification.StencilCodec.fit_takes_sound
#print axioms BuriKernel.Verification.StencilCodec.probe_next_in_bounds

-- ARM64/x86-64 stencil extractor instruction classifiers & rewriters (crates/stencil/.../{extract.rs,x86.rs})
#print axioms BuriKernel.Verification.StencilExtract.cond_invert_involution
#print axioms BuriKernel.Verification.StencilExtract.ls_scale_sound
#print axioms BuriKernel.Verification.StencilExtract.to_unsigned_offset_sound
#print axioms BuriKernel.Verification.StencilExtract.may_read_sound
#print axioms BuriKernel.Verification.StencilExtract.to_add_sub_imm_sound
#print axioms BuriKernel.Verification.StencilExtract.is_rex_w_sound
#print axioms BuriKernel.Verification.StencilExtract.is_rip_modrm_sound
#print axioms BuriKernel.Verification.StencilExtract.rip_disp_span_in_bounds

-- ARM64 build-image relocation and dead-strip hole kernel (P0-03)
#print axioms BuriKernel.Verification.BuildImage.encode_arm64_branch26_sound
#print axioms BuriKernel.Verification.BuildImage.encode_arm64_page21_sound
#print axioms BuriKernel.Verification.BuildImage.verify_strip_holes_sound

-- TAPI/libSystem YAML single-quote sanitizer, bracket depth, and ar-span kernel (P0-30)
#print axioms BuriKernel.Verification.TapiScan.is_safe_tbd_single_quoted_symbol_sound
#print axioms BuriKernel.Verification.TapiScan.step_bracket_depth_no_underflow
#print axioms BuriKernel.Verification.TapiScan.checked_ar_member_span_in_bounds

-- BAM2 CSR archive-index bucketing, CSR offset validation, and checked section-span kernel (P0-31)
#print axioms BuriKernel.Verification.ArchiveIndex.bucket_of_in_bounds
#print axioms BuriKernel.Verification.ArchiveIndex.verify_csr_heads_sound
#print axioms BuriKernel.Verification.ArchiveIndex.checked_bam2_span_in_bounds

-- Build-tool JSON doc recursion-depth guard and plain generator-anchor scanner kernel (P0-22)
#print axioms BuriKernel.Verification.BuildGuards.enter_doc_depth_bounded
#print axioms BuriKernel.Verification.BuildGuards.plain_anchors_sound

-- Runtime JIT loader W^X layout, Reader cursor, and ARM64 branch-stub kernel (P0-13, cli/runtime/pure_loader.rs)
#print axioms BuriKernel.Verification.PureLoader.page_align_up_sound
#print axioms BuriKernel.Verification.PureLoader.compute_wx_layout_non_overlapping
#print axioms BuriKernel.Verification.PureLoader.reader_take_span_in_bounds
#print axioms BuriKernel.Verification.PureLoader.encode_arm64_branch26_rel_sound

-- Verifier TCB core scalar, interval, comparison, and cycle-checking kernel (P0-33 & P0-34)
#print axioms BuriKernel.Verification.VerifyCore.int_prim_range_exact
#print axioms BuriKernel.Verification.VerifyCore.int_fits_prim_iff_in_range
#print axioms BuriKernel.Verification.VerifyCore.interval_fits_prim_sound
#print axioms BuriKernel.Verification.VerifyCore.normalize_cmp_fact_float_none
#print axioms BuriKernel.Verification.VerifyCore.normalize_cmp_fact_int_sound
#print axioms BuriKernel.Verification.VerifyCore.interval_add_lo_sound
#print axioms BuriKernel.Verification.VerifyCore.interval_add_hi_sound
#print axioms BuriKernel.Verification.VerifyCore.interval_sub_lo_sound
#print axioms BuriKernel.Verification.VerifyCore.interval_sub_hi_sound
#print axioms BuriKernel.Verification.VerifyCore.interval_mul_nonneg_const_lo_sound
#print axioms BuriKernel.Verification.VerifyCore.interval_mul_nonneg_const_hi_sound
#print axioms BuriKernel.Verification.VerifyCore.interval_mul_nonneg_hi_sound
#print axioms BuriKernel.Verification.VerifyCore.interval_is_contradictory_sound
#print axioms BuriKernel.Verification.VerifyCore.mutual_cycle_requires_decreases
#print axioms BuriKernel.Verification.VerifyCore.cycle_requires_measure
#print axioms BuriKernel.Verification.VerifyCore.scc_requires_tracking_sound
#print axioms BuriKernel.Verification.VerifyCore.verify_scc_order_sound
#print axioms BuriKernel.Verification.VerifyCore.verify_scc_cycle_same_scc

-- LLVM counted-loop bounds-check and overflow elimination kernel (P0-35)
#print axioms BuriKernel.Verification.LoopBounds.fits_i64_range_sound
#print axioms BuriKernel.Verification.LoopBounds.is_safe_i64_divisor_sound
#print axioms BuriKernel.Verification.LoopBounds.fits_mul_i64_bounds_exact
#print axioms BuriKernel.Verification.LoopBounds.step_no_overflow_sound
#print axioms BuriKernel.Verification.LoopBounds.bounds_guard_implies_in_range
#print axioms BuriKernel.Verification.LoopBounds.linear_sum_no_overflow_sound
#print axioms BuriKernel.Verification.LoopBounds.deferred_max_trips_for_sums_sound
#print axioms BuriKernel.Verification.LoopBounds.deferred_product_bounds_sound
#print axioms BuriKernel.Verification.LoopBounds.version_entry_guard_sound
#print axioms BuriKernel.Verification.LoopBounds.interval_add_i64_sound
#print axioms BuriKernel.Verification.LoopBounds.interval_sub_i64_sound
#print axioms BuriKernel.Verification.LoopBounds.interval_mul_i64_sound

-- Middle-end narrowing (±1 overflow elision, U64 < ArrayLen) and checked range-length guard kernel (P0-37)
#print axioms BuriKernel.Verification.NarrowGuard.elide_inc_overflow_sound
#print axioms BuriKernel.Verification.NarrowGuard.elide_dec_overflow_sound
#print axioms BuriKernel.Verification.NarrowGuard.u64_lt_i64_len_sound
#print axioms BuriKernel.Verification.NarrowGuard.checked_range_len_sound

-- Middle RC cancellation, Unbox sinking, ArraySlice back-edge reuse, and packed-IR cursor kernel (P0-38)
#print axioms BuriKernel.Verification.RcOpt.cancel_pair_preserves_refcount_floor
#print axioms BuriKernel.Verification.RcOpt.step_rc_pair_scan_sound
#print axioms BuriKernel.Verification.RcOpt.sink_unbox_no_use_after_free
#print axioms BuriKernel.Verification.RcOpt.reuse_slice_back_edge_unique_use
#print axioms BuriKernel.Verification.RcOpt.packed_take_span_in_bounds

-- LLVM argument-based noalias & unique owned-list mutation guard kernel (P0-36)
#print axioms BuriKernel.Verification.LlvmAlias.arg_based_transfer_sound
#print axioms BuriKernel.Verification.LlvmAlias.arg_based_meet_monotone
#print axioms BuriKernel.Verification.LlvmAlias.verify_argument_based_noalias_sound
#print axioms BuriKernel.Verification.LlvmAlias.arg_based_mem_access_sound
#print axioms BuriKernel.Verification.LlvmAlias.return_noalias_allowed_sound
#print axioms BuriKernel.Verification.LlvmAlias.single_pointer_param_noalias_allowed_sound
#print axioms BuriKernel.Verification.LlvmAlias.classify_list_result_sound
#print axioms BuriKernel.Verification.LlvmAlias.verify_unique_list_use_sound
#print axioms BuriKernel.Verification.LlvmAlias.unique_list_use_excludes_all_sharing
#print axioms BuriKernel.Verification.LlvmAlias.can_promote_following_list_sound
#print axioms BuriKernel.Verification.LlvmAlias.is_useful_loop_param_sound
#print axioms BuriKernel.Verification.LlvmAlias.is_list_param_eligible_and_held_taken_sound

-- Runtime scalar-index kernel (P1-07, cli/runtime/pure_scalars.rs)
#print axioms BuriKernel.Verification.PureScalars.is_utf8_scalar_start_iff
#print axioms BuriKernel.Verification.PureScalars.marks_count_pos_and_bucket_in_bounds
#print axioms BuriKernel.Verification.PureScalars.stride_bounds_sound
#print axioms BuriKernel.Verification.PureScalars.next_slot_in_bounds
#print axioms BuriKernel.Verification.PureScalars.index_covers_iff
#print axioms BuriKernel.Verification.PureScalars.index_covers_refl
#print axioms BuriKernel.Verification.PureScalars.index_covers_trans
#print axioms BuriKernel.Verification.PureScalars.count_starts_sound
#print axioms BuriKernel.Verification.PureScalars.walk_scalar_offset_in_bounds
#print axioms BuriKernel.Verification.PureScalars.partition_bucket_sound

-- Runtime allocator & memory layout kernel (P1-08, cli/runtime/pure_memory.rs)
#print axioms BuriKernel.Verification.PureMemory.alloc_class_size_exact
#print axioms BuriKernel.Verification.PureMemory.alloc_class_size_sound
#print axioms BuriKernel.Verification.PureMemory.alloc_class_size_strictly_monotone
#print axioms BuriKernel.Verification.PureMemory.alloc_class_for_step_sound
#print axioms BuriKernel.Verification.PureMemory.alloc_small_step_index_sound
#print axioms BuriKernel.Verification.PureMemory.page_align_down_sound
#print axioms BuriKernel.Verification.PureMemory.page_align_up_delta_sound
#print axioms BuriKernel.Verification.PureMemory.page_end_offset_bounds
#print axioms BuriKernel.Verification.PureMemory.cap_word_roundtrip
#print axioms BuriKernel.Verification.PureMemory.grown_capacity_sound
#print axioms BuriKernel.Verification.PureMemory.checked_block_size_sound
#print axioms BuriKernel.Verification.PureMemory.arena_block_bytes_sound
#print axioms BuriKernel.Verification.PureMemory.arena_block_len_checked_sound
#print axioms BuriKernel.Verification.PureMemory.arena_handle_roundtrip

-- Verifier onCrash durability lattice & discharge kernel
#print axioms BuriKernel.Verification.VerifyCore.crash_state_is_clean_iff
#print axioms BuriKernel.Verification.VerifyCore.crash_join_unknown_dirty_sound
#print axioms BuriKernel.Verification.VerifyCore.crash_short_circuit_unknown_dirty_sound
#print axioms BuriKernel.Verification.VerifyCore.crash_sync_discharges_path_sound
#print axioms BuriKernel.Verification.VerifyCore.crash_return_durable_ok_sound
#print axioms BuriKernel.Verification.VerifyCore.crash_summary_may_dirty_unknown_sound

-- Verifier bounded-path, counterexample-validation, and Equal-congruence kernel
#print axioms BuriKernel.Verification.VerifyCore.bounded_paths_push_truncates_iff
#print axioms BuriKernel.Verification.VerifyCore.bounded_paths_merge_truncated_sound
#print axioms BuriKernel.Verification.VerifyCore.bounded_paths_is_complete_iff
#print axioms BuriKernel.Verification.VerifyCore.counterexample_is_valid_sound
#print axioms BuriKernel.Verification.VerifyCore.equal_allows_field_congruence_sound
#print axioms BuriKernel.Verification.VerifyCore.span_elision_safe_sound

-- Verifier onCrash flag lattice, contract/unfold/cycle gates, and structural-eq/trap-free gates
#print axioms BuriKernel.Verification.VerifyCore.crash_mark_dirty_clears_pending_sync
#print axioms BuriKernel.Verification.VerifyCore.crash_join_flags_monotone
#print axioms BuriKernel.Verification.VerifyCore.crash_lambda_taints_closure_sound
#print axioms BuriKernel.Verification.VerifyCore.crash_call_marks_unknown_dirty_sound
#print axioms BuriKernel.Verification.VerifyCore.crash_summary_err_is_dirty_sound
#print axioms BuriKernel.Verification.VerifyCore.crash_write_atomic_records_pending_sync_sound
#print axioms BuriKernel.Verification.VerifyCore.can_unfold_pure_callee_sound
#print axioms BuriKernel.Verification.VerifyCore.can_assume_callee_ensures_sound
#print axioms BuriKernel.Verification.VerifyCore.can_assume_callee_transitions_sound
#print axioms BuriKernel.Verification.VerifyCore.scc_member_is_unmeasured_sound
#print axioms BuriKernel.Verification.VerifyCore.contract_edge_is_unverified_sound
#print axioms BuriKernel.Verification.VerifyCore.struct_has_structural_eq_sound
#print axioms BuriKernel.Verification.VerifyCore.call_trait_is_trap_free_sound

-- Core IR operational semantics & VC certificate checker kernel (Option 2A)
#print axioms BuriKernel.Verification.VerifyVc.vc_fact_holds_from_sound
#print axioms BuriKernel.Verification.VerifyVc.vc_check_div_safe_sound
#print axioms BuriKernel.Verification.VerifyVc.vc_check_arith_no_overflow_sound
#print axioms BuriKernel.Verification.VerifyVc.vc_check_bounds_safe_sound
#print axioms BuriKernel.Verification.VerifyVc.vc_check_neg_no_overflow_sound
#print axioms BuriKernel.Verification.VerifyVc.vc_step_op_sound
#print axioms BuriKernel.Verification.VerifyVc.vc_check_program_sound
