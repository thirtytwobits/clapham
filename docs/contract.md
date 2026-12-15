# Operation contract

Clapham defines transport-independent operations. Applications own OAuth grant issuance,
account and resource policy, persistence, workspace ownership and lifecycle. The core has
no dependency on MCP or another application. Changes to these guarantees update their test
evidence in the same change. `cargo xtask docs` checks evidence references and quickstart drift.

Dependency evidence: [boundary tests](../tools/xtask/src/boundaries.rs),
`refuses_other_pieces_in_every_dependency_kind_even_when_renamed`.

## C01: Typed definitions and descriptor wire form

Typed handlers derive input schemas for deserialisation and output schemas for serialisation.
Wire conversion occurs inside the dispatcher. Names, descriptions, object-root input schemas,
optional output schemas, effects, required scopes, policy names, preview, records and CLI
settings remain transport-independent descriptor data. Unknown descriptor fields are refused.

Evidence: [descriptor tests](../crates/clapham/tests/contract.rs),
`descriptor_round_trips_and_validates_against_the_published_schema`,
`requires_an_input_schema_with_an_explicit_object_root` and
`refuses_malformed_and_unknown_descriptor_fields`;
[typed tests](../crates/clapham/tests/configuration.rs),
`typed_authoring_preserves_schema_constraints_refusals_and_conversion_failures`,
`typed_schemas_preserve_nested_references_renaming_and_unknown_field_rules`,
`typed_conversion_failures_preserve_dispatch_evidence_and_output_validation` and
`typed_outcomes_preserve_content_error_status_and_evidence`.

## C02: OAuth authority and permissions

Trusted middleware supplies verified issuer, audience, subject, client, scopes and extension
claims. Configured issuer/audience bindings and every required scope are checked by the shared
runner. Host admission can restrict a grant but cannot grant missing scopes. Effects describe
behaviour; confirmation grants no authority. Resource policies receive verified context and
typed input before handler dispatch, including grant-specific resource restrictions.

HTTP introspection is bounded to 64 KiB and uses the OAuth library and validates activity, issuer, audience, subject,
expiry and not-before. A stdio host binds verified authority to its private connection. A
local attachment is served under the authority the host's grantor builds, only after the
connection presents the endpoint file's token in a well-formed greeting before its deadline.
The grantor hears once of each granted connection's close, with the grant it was served under,
before the listener's `serve` returns. The listener closes its side of a connection after the
grantor has heard it. A CLI waits for the host to close the attachment unless the transport
fails or the operation deadline expires.
Request arguments and metadata cannot replace authority. Scope elevation is controlled by
the authorisation server.

Evidence: [core permission tests](../crates/clapham/tests/configuration.rs),
`equivalent_grants_have_equivalent_access_and_resource_binding_is_checked` and
`composition_aliases_preserve_intrinsic_requirements_and_original_handler_names` and
`policies_accept_schema_annotations_but_reject_validation_and_default_changes`;
[introspection tests](../crates/clapham-mcp-server/src/oauth.rs),
`introspected_authority_checks_activity_issuer_audience_and_validity`;
[HTTP/CLI integration](../crates/clapham-conformance/tests/oauth_operations.rs),
`verified_grants_scopes_resource_policies_and_cli_records_share_one_runner` and
`oversized_terminal_outcomes_report_the_size_error_without_rewriting_domain_refusals`;
[greeting reply test](../crates/clapham-mcp-server/src/local.rs),
`a_failed_greeting_reply_releases_the_grant_once`;
[local attachment tests](../crates/clapham-conformance/tests/mcp_local.rs),
`a_local_attachment_is_served_under_the_grant_built_from_its_name`,
`a_wrong_token_or_malformed_greeting_closes_before_the_grantor_runs`,
`a_refused_grant_closes_the_attachment_as_unauthenticated`,
`the_grantor_hears_an_attachment_detach_under_the_grant_it_was_served`,
`shutdown_detaches_a_granted_client_that_has_not_started_mcp`,
`shutdown_reports_each_attachment_it_closes_before_serve_returns`,
`an_attachment_the_grantor_refused_is_not_reported_detached`,
`a_remote_cli_closes_once_the_grantor_has_heard_its_attachment_detach`,
`a_greeting_that_misses_its_deadline_is_closed`,
`connections_beyond_the_pending_bound_are_closed_on_accept`,
`the_endpoint_file_is_readable_by_its_owner_alone` and
`a_listener_leaves_an_endpoint_file_another_listener_replaced`.

## C03: One atomic configuration path

JSON and typed Rust configuration use one model and composition/semantic validation path.
JSON can be loaded, supplied with executable registrations and extended programmatically.
Equivalent definitions and restrictions produce equivalent sets and revisions. Configuration
preserves intrinsic provider requirements and adds restrictions. Unknown registrations,
duplicate sources/names, invalid aliases/schemas, incompatible policies and exhausted budgets
refuse composition. Schema compilation is offline. Each namespace has one owner.

Evidence: [configuration tests](../crates/clapham/tests/configuration.rs),
`json_rust_and_mixed_configuration_share_definitions_permissions_and_revisions`,
`json_rust_and_mixed_configuration_reject_the_same_semantic_errors` and
`composition_aliases_preserve_intrinsic_requirements_and_original_handler_names` and
`policies_accept_schema_annotations_but_reject_validation_and_default_changes`;
[composition tests](../crates/clapham/tests/composition.rs),
`refuses_repeated_namespaces_even_without_operations_and_reserves_its_own`,
`refuses_invalid_input_and_output_schemas_and_unresolved_external_references` and
`checks_each_schema_size_at_the_exact_serialised_byte_boundary`.

## C04: Selection and revisions identify definitions

Selections are sorted, deduplicated subsets bound to their originating set and its clones.
Canonical SHA-256 revisions depend on descriptors and relevant remote bindings, independently
of construction order. Revisions and selections do not grant authority. Scope and policy
requirements participate in descriptor revisions; handler implementations and host policy do not.

Evidence: [call tests](../crates/clapham/tests/calls.rs),
`selection_lists_a_sorted_deduplicated_subset_and_refuses_unknown_names`,
`an_unselected_or_foreign_selection_never_runs_a_handler_or_gate`,
`revision_selection_accounts_only_for_selected_descriptors_and_bindings` and
`revision_bound_selection_matches_an_independent_golden_digest`;
[composition tests](../crates/clapham/tests/composition.rs),
`revision_is_independent_of_contribution_and_nested_object_key_order`.

## C05: Shared execution boundary

Pre-cancelled calls stop first. The runner otherwise checks selection, OAuth resource binding,
scopes, input/schema conversion, host admission, preview, locality and typed resource policies
before dispatch. Resource-policy refusals use the operation's declared codes and categories,
with not-dispatched evidence. Policy input-conversion errors remain dispatcher errors.
Successful output is schema-validated. Pending or denied admission never runs
the handler. Resource policies do not run during discovery because resource input is absent.
Trusted low-level invocation remains a dispatch primitive; external adapters use the set runner.
Plain composition may omit the OAuth resource binding for hosts that establish issuer and
audience elsewhere. HTTP servers require an explicit binding, supplied by `Configuration` or
`ComposeOptions::oauth`.

Evidence: [call tests](../crates/clapham/tests/calls.rs),
`pre_cancelled_calls_skip_validation_and_admission_without_dispatch`,
`input_validation_precedes_the_gate_and_prevents_dispatch`,
`pending_and_denied_admission_do_not_dispatch_and_precede_preview_checks` and
`preview_requires_support_and_is_passed_unchanged_to_the_handler`;
[configuration tests](../crates/clapham/tests/configuration.rs),
`json_rust_and_mixed_configuration_share_definitions_permissions_and_revisions` and
`resource_policy_cancellation_stops_before_handler_dispatch`,
`resource_policy_refusals_obey_declarations_and_preserve_not_dispatched_evidence` and
`policy_input_conversion_failure_remains_a_dispatcher_error`;
[HTTP authority tests](../crates/clapham-conformance/tests/mcp_http.rs),
`http_requires_an_explicit_oauth_resource_binding` and
`mismatched_verified_authority_is_rejected`.

## C06: Refusals retain contributor codes

Declared handler and resource-policy refusals retain code, message, details, retryability and evidence. Their
category comes from the descriptor. An undeclared code becomes `undeclared_refusal`, retaining
the original refusal and its evidence. Dispatcher refusals do not require declarations, and a
record-sink refusal the handler returns is carried unchanged without declaration; the runner
recognises the call's 32 most recent distinct sink refusals.
Categories map to CLI exits: usage 2, invalid input 65, not found 66, conflict 67, refused 77,
unavailable 69, interrupted 75, configuration 78 and internal 70.

Evidence: [call tests](../crates/clapham/tests/calls.rs),
`declared_refusals_keep_the_code_and_use_the_descriptors_category` and
`undeclared_handler_refusals_preserve_the_original_including_reserved_looking_codes`,
`a_returned_sink_refusal_is_carried_unchanged_without_declaration`,
`an_earlier_sink_refusal_is_carried_unchanged_after_later_ones` and
`a_handler_refusal_other_than_the_sinks_still_requires_declaration`;
[process tests](../crates/clapham-conformance/tests/cli_process.rs),
`every_refusal_category_uses_one_json_stderr_line_and_its_exit_code`.

Evidence: [typed refusal tests](../crates/clapham/tests/configuration.rs),
`typed_handlers_cannot_pass_domain_refusals_off_as_conversion_failures`.

## C07: Evidence records dispatch knowledge

`not_dispatched` means the handler was not entered; `completed` means a response completed;
`uncertain` leaves effects unresolved. In-flight cancellation drops the handler future and
returns uncertain evidence. Cancellation wins if completion is ready at the same poll.
Explicit handler evidence survives output-validation failures. Completed does not imply
atomic effects, rollback or durable publication.

Evidence: [composition tests](../crates/clapham/tests/composition.rs),
`cancelling_a_scripted_in_flight_handler_yields_uncertain_evidence`,
`cancellation_wins_when_the_held_handler_is_also_ready_to_complete` and
`handler_refusals_and_uncertain_remote_evidence_pass_through_unchanged`;
[call tests](../crates/clapham/tests/calls.rs),
`invalid_output_is_an_internal_completed_refusal`.

## C08: Outcomes and ordered records

Absent structured output differs from JSON null; absent content differs from an empty list.
Adapters own native content types and carry opaque content through the core. Tool-reported
errors remain outcomes and do not undergo successful-output validation. Records are awaited
in order before one terminal result. MCP carries records under the records extension: one
notification per record on the call's response stream, acknowledged by a request bound to the
grant that began the call. Producers wait for the client sink to accept and acknowledge each
record. Closing the response stream cancels work. Tool-result metadata names absent outcome
fields and marks refusals, so MCP preserves absent content, an absent result and an error
outcome whose result has a refusal's shape.
Acknowledgements are admitted outside the request limits; repeating the last is accepted, and
the client cancels on one it cannot confirm. The record sink refuses a notification over
the message bound with `result_too_large` and an unacknowledged record with
`record_delivery_failed`, both with uncertain evidence, and a handler that returns the
refusal carries it unchanged (C06). A client without the extension receives the final result
alone. An outcome over the message bound becomes `result_too_large` with uncertain evidence;
an oversized existing domain refusal fails the reply instead of changing its code.

Evidence: [call type tests](../crates/clapham/tests/call_types.rs),
`ordered_content_keeps_all_block_kinds_and_binary_payloads_without_fetching` and
`absent_and_null_structured_results_and_absent_and_empty_content_remain_distinct`;
[call tests](../crates/clapham/tests/calls.rs),
`streaming_records_arrive_in_order_before_the_result_with_backpressure`;
[HTTP/CLI integration](../crates/clapham-conformance/tests/oauth_operations.rs),
`verified_grants_scopes_resource_policies_and_cli_records_share_one_runner` and
`oversized_terminal_outcomes_report_the_size_error_without_rewriting_domain_refusals`;
[CLI over MCP](../crates/clapham-conformance/tests/cli_mcp.rs),
`the_cli_receives_the_outcome_the_operation_returned_over_http_and_stdio`;
[result mapping](../crates/clapham-mcp-server/src/mapping.rs),
`outcomes_name_their_absent_fields_in_result_metadata` and
`refusal_results_are_marked_apart_from_error_outcomes`;
[MCP records tests](../crates/clapham-conformance/tests/mcp_records.rs),
`records_arrive_in_order_each_acknowledged_before_the_result_over_stdio`,
`records_stream_before_the_result_while_the_call_holds_every_permit_over_http`,
`a_client_without_the_extension_receives_the_result_alone_over_stdio`,
`acknowledgements_are_idempotent_and_bound_to_the_record_sent_over_stdio`,
`acknowledgements_from_another_grant_are_refused_over_http`,
`the_acknowledgement_path_answers_nothing_else_over_http`,
`an_oversized_record_refuses_the_call_with_uncertain_evidence`,
`cancelling_a_call_awaiting_acknowledgement_drops_its_handler_over_stdio` and
`closing_the_stream_cancels_a_call_awaiting_acknowledgement_over_http`;
[client records tests](../crates/clapham-mcp-client/tests/records.rs),
`a_streaming_tool_passes_records_to_the_sink_and_acknowledges_each_after_it`,
`a_result_completes_the_call_while_its_acknowledgement_reply_is_outstanding`,
`a_refused_acknowledgement_cancels_the_call_with_uncertain_evidence`,
`a_sink_refusal_cancels_the_call_without_acknowledging`,
`a_record_out_of_sequence_cancels_the_call` and
`a_lost_acknowledgement_reply_is_repeated_over_http`;
[rmcp server facts](../crates/clapham-mcp-server/src/rmcp_facts.rs),
`held_call_notifications_precede_its_result_in_order_over_stdio`,
`held_call_notifications_precede_its_result_in_order_over_stateless_http`,
`custom_requests_reach_the_handler_while_a_call_is_held_over_stdio` and
`custom_requests_reach_the_handler_while_a_call_is_held_over_stateless_http`;
[rmcp client facts](../crates/clapham-mcp-client/tests/rmcp_facts.rs),
`custom_notifications_during_a_call_reach_the_client_handler` and
`custom_notification_handlers_are_not_ordered_with_one_another`.

## C09: Discovery respects authority

Describe and MCP discovery list selected, scope-admitted and host-admitted definitions.
Named discovery hides unknown, unselected and denied names consistently. Invocation rechecks
permissions and resource access. Built-in discovery and version consume the same budgets as
contributed operations. Discovery is bounded, and resource policies are deferred until calls.
The gate's decision for `clapham.describe` admits or refuses discovery as a whole. A paged read
consults the gate for each operation once, on the page that holds it. An unselected built-in
refuses as any unselected operation does. An alias in `ComposeOptions::built_ins` answers as
its built-in does and is admitted under its own name.

Evidence: [built-in tests](../crates/clapham/tests/builtins.rs),
`selection_membership_and_admission_hide_names_with_the_same_unknown_refusal`,
`discovery_rechecks_changing_gate_state_on_each_request`,
`discovery_accepts_the_exact_utf8_result_budget_and_refuses_one_byte_less`,
`version_reports_the_core_and_exact_application_metadata_from_composition`,
`a_built_in_alias_answers_as_its_built_in_does_under_a_contributed_name` and
`a_built_in_alias_must_be_a_new_name_in_a_contributed_namespace`;
[resolution tests](../crates/clapham/tests/resolution.rs),
`admission_follows_selection_scopes_gate_and_resource_binding`,
`denying_describe_refuses_discovery` and
`a_children_read_resumed_after_any_child_neither_repeats_nor_skips_one`;
[MCP tests](../crates/clapham-conformance/tests/mcp.rs),
`discovery_declares_capabilities_without_describing_every_operation`,
`a_paged_catalogue_consults_the_gate_once_per_operation`,
`a_gate_change_between_pages_repeats_no_operation_and_skips_no_admitted_one` and
`a_cursor_from_another_selection_is_stale`.

## C10: Adapters preserve the call boundary

The server-backed CLI derives commands and input binding from admitted descriptors. Against a
daemon it is Clapham's MCP client, over Streamable HTTP or stdio: it resolves the command an
invocation names through the resolve extension, whether or not the daemon's selection exposes
`clapham.describe`, compiles only that operation's input schema, and sends operation arguments
as `tools/call` arguments and a dry run as preview metadata, not authority claims, and
cancelling closes the call's response stream. A credential the daemon does not accept refuses
as `mcp_unauthenticated`; the daemon's refusal before dispatch, such as `insufficient_scope`
or `server_busy`, reaches the CLI unchanged. Whole-object JSON and property arguments cannot be mixed.
Confirmation and unsupported-preview parsing precede stdin reads. Human output uses
fields/tables; pipes use versioned NDJSON. HTTP disables redirects and retries. Trusted
in-process CLI embedding requires host-verified authority and runs only its selection. The
top-level `describe` command runs `clapham.describe` only while it is selected or served. The
MCP server reports the application's identity where composition recorded one.

MCP tools/resources use rmcp and the shared runner. HTTP authenticates each request before
body consumption; concurrent requests keep separate contexts. Byte/request budgets remain
finite. Oversized existing refusals are not replaced by different domain codes.

Evidence: [CLI tests](../crates/clapham-cli/tests/tree.rs),
`json_cannot_mix_with_positionals_and_unknown_arguments_are_usage`,
`a_selection_limits_the_commands_and_calls_to_the_selected_operations` and
`describe_is_an_ordinary_command_while_clapham_describe_is_unselected`;
[execution tests](../crates/clapham-cli/tests/execution.rs),
`confirmations_and_dry_runs_are_checked_before_stdin_is_read`;
[CLI over MCP](../crates/clapham-conformance/tests/cli_mcp.rs),
`the_cli_discovers_a_selection_that_does_not_expose_describe`,
`a_daemon_resolves_a_command_as_its_catalogue_does_over_http_and_stdio`,
`a_scope_refusal_reaches_the_cli_unchanged_over_http_and_stdio`,
`a_busy_daemons_refusal_reaches_the_cli_unchanged`,
`a_cli_dry_run_reaches_the_daemon_as_preview_metadata`,
`cancelling_a_cli_call_drops_the_daemons_handler_over_http` and
`cancelling_a_cli_call_drops_the_daemons_handler_over_stdio`;
[HTTP tests](../crates/clapham-conformance/tests/mcp_http.rs),
`unmapped_credentials_are_refused_before_body_or_gate_or_handler` and
`concurrent_requests_keep_their_own_authenticated_auths`;
[MCP tests](../crates/clapham-conformance/tests/mcp.rs),
`the_catalogue_extension_lists_the_selection_without_exposing_describe`,
`resolve_returns_the_deepest_admitted_node_and_pages_its_children`,
`oversized_refusal_closes_instead_of_changing_its_code` and
`discovery_reports_the_application_identity_or_clapham`;
[remote CLI tests](../crates/clapham-cli/tests/remote.rs),
`connecting_reads_nothing_and_an_invocation_resolves_only_its_command`,
`an_invocation_compiles_only_the_input_schema_of_the_operation_it_runs` and
`describe_is_an_ordinary_command_while_the_service_does_not_serve_clapham_describe`.

## C11: Remote bindings fence definitions and effects

The host establishes audience-appropriate upstream credentials and explicit local scope
requirements. Remote hints cannot grant permissions. Bindings pin selected definitions and
credential scope. Notifications and failed refreshes invalidate stale bindings. Lost replies
and invocation deadlines are uncertain. Reconnecting does not replay effects. Remote domain
refusals remain structured tool-error outcomes with their original codes. Records paced by
acknowledgement are outside the connection's lifetime notification and byte budgets; one sent
ahead of its acknowledgement is counted. A direct call has no deadline: its caller bounds it.
Connection, discovery, invocation and finite HTTP request deadlines run on `McpConfig::clock`.
A server's HTTP refusal before dispatch is `mcp_forbidden` for missing scopes or `mcp_busy`
for a full queue, with not-dispatched evidence, for a binding; its structured refusal reaches
a direct call unchanged, as does a tool result the server marks as a refusal. An abandoned
catalogue read closes its connection. Closing a stream connection that has not failed closes its
output and resolves once the server has closed its own, or at the connection's operation deadline.
Concurrent callers share that deadline and completion even if the first caller stops waiting.

Evidence: [client tests](../crates/clapham-mcp-client/tests/contracts.rs),
`effects_describe_behaviour_without_granting_or_removing_oauth_scopes`,
`notifications_and_refresh_guard_pinned_definitions`,
`binding_and_selection_revisions_fence_metadata_and_credentials`,
`applied_effect_with_lost_reply_is_uncertain_and_never_replayed`,
`discovery_bounds_and_failed_refresh_invalidate_existing_bindings`,
`the_host_clock_drives_connection_discovery_and_call_deadlines`,
`closing_a_stream_connection_resolves_once_the_server_closes_its_output` and
`closing_a_stream_connection_resolves_at_its_deadline_on_the_host_clock`;
[client records tests](../crates/clapham-mcp-client/tests/records.rs),
`a_direct_call_streams_records_without_spending_the_notification_budget`,
`records_sent_ahead_of_their_acknowledgement_spend_the_notification_budget` and
`an_abandoned_catalogue_read_closes_the_connection`;
[client HTTP tests](../crates/clapham-mcp-client/src/http.rs),
`a_tool_call_post_has_no_request_deadline` and
`finite_requests_and_get_headers_keep_deadlines`;
[client HTTP integration](../crates/clapham-mcp-client/tests/http.rs),
`an_unaccepted_credential_refuses_the_connection_as_unauthenticated` and
`a_refusal_before_dispatch_is_bounded_for_bindings_and_unchanged_for_direct_calls`.

## C12: Cross-adapter conformance

Fresh fixtures compare results, refusals, exit codes, visibility and ordered records. A
fixture composes contributions or a configuration with its resource policies and exposures.
The reference executable composes the same fixture and runs all seven front ends, including the
CLI against its daemon over MCP Streamable HTTP and stdio. An operation
hidden before CLI parsing fails as `usage`; one hidden before remote binding fails as
`mcp_selection`. Visible-operation domain refusal fields, including evidence, are compared
unchanged. A resource policy attached by an exposure or named by a descriptor refuses with its
operation's declared code and category and `not_dispatched` evidence through every front end.
A case's projection applies identically to the baseline's result, MCP results and CLI data; what
it keeps is compared exactly. A case without a projection compares its whole result.

Evidence: [harness tests](../crates/clapham-conformance/tests/harness.rs),
`dropping_retryable_fails_the_harness`, `changed_refusal_codes_and_categories_fail`,
`changed_refusal_evidence_fails`,
`resource_policies_attached_by_exposure_and_descriptor_refuse_in_the_baseline`,
`wrong_records_early_results_and_duplicate_results_fail`,
`namespace_collision_and_missing_cases_fail_before_a_driver_starts`,
`minted_results_differ_without_a_projection`, `projected_minted_results_pass`,
`projected_results_still_compare_what_they_keep` and `projections_apply_to_cli_data`;
[process matrix](../examples/lists/tests/conformance.rs),
`lists_passes_every_front_end_as_real_processes`.
