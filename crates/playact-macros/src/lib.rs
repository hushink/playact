//! Proc-macro DSL and derives for `playact`.
//!
//! [`bt!`] builds a behavior tree from nested blocks and expands to
//! `BehaviorTreeBuilder` calls. [`BtNode`] derives the `Node` boilerplate for a
//! custom struct, and [`BlackboardState`] derives typed blackboard keys and
//! read/write helpers. The macros only generate code; they do not depend on an
//! async runtime or pull in domain types.
//!
//! ```ignore
//! use playact::prelude::*;
//!
//! let tree = bt!(World, "player", reactive_selector {
//!     sequence {
//!         condition("low_hp", |ctx| ctx.world_ref().hp < 0.3),
//!         action("drink", |_| Status::Success),
//!     },
//!     action("patrol", |_| Status::Running),
//! })?;
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{DeriveInput, Ident, LitStr, Token, Type, braced, parenthesized, parse_macro_input};

mod blackboard_state;
mod bt_node;

struct TreeInput {
    world: Type,
    name: LitStr,
    root: Node,
}

struct Node {
    kind: Ident,
    args: Option<TokenStream2>,
    children: Option<Vec<Node>>,
}

impl Parse for TreeInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let world: Type = input.parse()?;
        input.parse::<Token![,]>()?;
        let name: LitStr = input.parse()?;
        input.parse::<Token![,]>()?;
        let root: Node = input.parse()?;

        if !input.is_empty() {
            return Err(input.error("unexpected tokens after the root node"));
        }

        Ok(Self { world, name, root })
    }
}

impl Parse for Node {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let kind: Ident = input.parse()?;

        let args = if input.peek(syn::token::Paren) {
            let content;
            parenthesized!(content in input);
            Some(content.parse()?)
        } else {
            None
        };

        let children = if input.peek(syn::token::Brace) {
            let content;
            braced!(content in input);
            let nodes = Punctuated::<Node, Token![,]>::parse_terminated(&content)?;
            Some(nodes.into_iter().collect())
        } else {
            None
        };

        Ok(Self {
            kind,
            args,
            children,
        })
    }
}

/// Builds a `BehaviorTree` with the nested DSL.
///
/// Syntax:
///
/// ```text
/// bt!(WorldType, "tree name", <root node>)
/// ```
///
/// Composite nodes: `sequence`, `reactive_sequence`, `selector`,
/// `reactive_selector`, `random_selector(seed)`, `weighted_random_selector(children, seed)`,
/// `utility_selector(children)`, `parallel(success, failure)`,
/// `mem_parallel(success, failure)`, `race`, `after`,
/// `switch(name, key, branches)`,
/// `if_then_else(condition) { then_child, else_child }` (exactly two children).
///
/// Decorator nodes: `inverter`, `always_succeed`, `always_fail`, `repeat(n)`,
/// `retry(n)`, `until_success`, `until_failure`, `probability(chance, seed)`,
/// `cooldown(duration)`, `cooldown_on_failure(duration)`,
/// `cooldown_on_any(duration)`, `cooldown_with_trigger(duration, trigger)`,
/// `entry_action(closure)`, `exit_action(closure)`,
/// `status_map(success, failure, running)`, `timeout(duration)`, `limiter(n)`,
/// `throttle(window, max)`, `guard(condition)`, `while_do(condition)`,
/// `on_change(key)`, `on_broadcast_event(key)`, `on_any_broadcast_event(keys)`,
/// `delay(duration)`, `retry_backoff(attempts, initial, max)`,
/// `run_once`, `scoped(name, inputs, outputs)`,
/// `contract(name, required, provided)`, `identified(id)`; a decorator block
/// must contain exactly one child.
///
/// Leaves: `action(name, closure)`, `try_action(name, closure)`,
/// `async_action(name, closure)`, `async_sequence(steps)`, `async_fallback(steps)`,
/// `async_parallel(steps)`, `async_parallel_with_thresholds(success, failure, steps)`,
/// `async_race(steps)`, `async_timeout(duration, step)`, `condition(name, closure)`, `wait(duration)`,
/// `wait_until(name, predicate)`, `wait_for_event(key)`,
/// `wait_for_any_event(keys)`, `wait_for_broadcast_event(key)`,
/// `wait_for_any_broadcast_event(keys)`,
/// `wait_for_key_change(key)`, `emit_event(name, key, event)`,
/// `emit_command(name, key, command)`, `emit_command_with(name, key, closure)`,
/// `set_value(name, key, value)`,
/// `expr_condition(name, expr)`, `expr_wait_until(name, expr)`,
/// `expr_set_value(name, key, expr)`, `expr_script(name, script)`,
/// `compare(name, key, op, value)`, `compare_keys(name, left, right, op)`,
/// `log`, `log_with_level`, `succeed`, `fail`, `always_running`, `noop`,
/// `subtree(factory)`, `raw(expression)`.
///
/// Expands to `Result<BehaviorTree<WorldType>, BuildError>`.
#[proc_macro]
pub fn bt(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as TreeInput);
    match expand_tree(input) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// Derives typed blackboard keys and conversion helpers for a named-field
/// struct.
///
/// ```ignore
/// #[derive(playact::BlackboardState)]
/// #[blackboard(prefix = "combat")]
/// struct CombatState {
///     hp: i32,
///     #[blackboard(rename = "max_hp")]
///     max_hp: i32,
/// }
///
/// let mut board = Blackboard::new();
/// CombatState { hp: 10, max_hp: 100 }.write_to(&mut board);
/// let state = CombatState::read_from(&board).unwrap();
/// ```
///
/// Each field generates an associated `Key<T>` constant named in
/// `SCREAMING_SNAKE_CASE` (for example `HP`). The key name uses
/// `prefix.field` (with field names or `#[blackboard(rename = "...")]`
/// suffixes), or `module_path!()::StructName.field` when no prefix is given.
/// The struct also gets `write_to(&mut Blackboard)` and
/// `read_from(&Blackboard) -> Option<Self>` methods requiring `Clone` for the
/// involved field types.
#[proc_macro_derive(BlackboardState, attributes(blackboard))]
pub fn derive_blackboard_state(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match blackboard_state::expand(input) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// Derives the `playact::Node` implementation for a custom node.
///
/// The struct must provide an inherent method with the same signature as
/// `Node::tick`. Missing inherent methods (`tick`, or an enabled
/// `abort`/`reset`/state method) are reported as a compile-time ambiguity error
/// rather than recursing at runtime: the generated delegations import a helper
/// trait with the same method names, so only an inherent method resolves
/// unambiguously.
///
///
/// ```ignore
/// #[derive(playact::BtNode)]
/// #[bt(world = World, name = "my_node")]
/// struct MyNode {
///     #[bt(id)]
///     id: playact::NodeId,
///     #[bt(children)]
///     children: Vec<playact::BoxedNode<World>>,
/// }
///
/// impl MyNode {
///     fn tick(&mut self, ctx: &mut playact::Context<'_, World>) -> playact::Status {
///         playact::Status::Success
///     }
/// }
/// ```
///
/// Struct attributes:
/// - `world = Type` (required): the `W` in `Node<W>`
/// - `name = "..."`: display name; defaults to the struct name
/// - `kind = "..."`: custom kind label; defaults to the struct name
/// - `abort`, `reset`, `own_state`, `state`: generate delegation to inherent
///   `abort`, `reset`, `save_own_state`/`load_own_state`, or
///   `save_state`/`load_state` methods respectively
///
/// Field attributes:
/// - `#[bt(id)]`: field becomes `Node::id()`; accepts `NodeId` or `Option<NodeId>`
/// - `#[bt(children)]`: field becomes `Node::children()`/`children_mut()`
///
/// The world type may be a concrete type or a generic parameter of the struct.
#[proc_macro_derive(BtNode, attributes(bt))]
pub fn derive_bt_node(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match bt_node::expand(input) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

fn expand_tree(input: TreeInput) -> syn::Result<TokenStream2> {
    let path = playact_path();
    let world = input.world;
    let name = input.name;
    let root_call = expand_node(&input.root, &path)?;

    Ok(quote! {
        #path::BehaviorTreeBuilder::<#world>::new(#name)
            #root_call
            .build()
    })
}

fn expand_node(node: &Node, path: &TokenStream2) -> syn::Result<TokenStream2> {
    let kind = node.kind.to_string();
    let node_kind = &node.kind;
    match kind.as_str() {
        "action"
        | "condition"
        | "wait"
        | "set_value"
        | "raw"
        | "try_action"
        | "async_action"
        | "async_sequence"
        | "async_fallback"
        | "async_parallel"
        | "async_parallel_with_thresholds"
        | "async_race"
        | "async_timeout"
        | "wait_until"
        | "wait_for_event"
        | "wait_for_any_event"
        | "wait_for_any_broadcast_event"
        | "wait_for_broadcast_event"
        | "wait_for_key_change"
        | "switch"
        | "switch_with_default"
        | "weighted_random_selector"
        | "weighted_random_sequence"
        | "utility_selector"
        | "compare"
        | "compare_keys"
        | "emit_event"
        | "emit_command"
        | "emit_command_with"
        | "publish_broadcast_event"
        | "log"
        | "log_with_level"
        | "expr_condition"
        | "expr_wait_until"
        | "expr_set_value"
        | "expr_script"
        | "simple_parallel"
        | "subtree" => {
            let args = require_args(node)?;
            reject_children(node)?;
            Ok(quote!(.#node_kind(#args)))
        }
        "succeed" | "fail" | "always_running" | "noop" => {
            reject_args(node)?;
            reject_children(node)?;
            Ok(quote!(.#node_kind()))
        }
        "expr_if_then_else" => {
            let args = require_args(node)?;
            let children = require_children(node)?;
            if children.len() != 2 {
                return Err(syn::Error::new(
                    node.kind.span(),
                    "`expr_if_then_else` requires exactly two children (then, else)",
                ));
            }
            let then_call = expand_node(&children[0], path)?;
            let else_call = expand_node(&children[1], path)?;
            Ok(quote!(.expr_if_then_else(
                #args,
                |__b| __b #then_call,
                |__b| __b #else_call
            )))
        }
        "if_then_else" => {
            let args = require_args(node)?;
            let children = require_children(node)?;
            if children.len() != 2 {
                return Err(syn::Error::new(
                    node.kind.span(),
                    "`if_then_else` requires exactly two children (then, else)",
                ));
            }
            let then_call = expand_node(&children[0], path)?;
            let else_call = expand_node(&children[1], path)?;
            Ok(quote!(.if_then_else(
                #args,
                |__b| __b #then_call,
                |__b| __b #else_call
            )))
        }
        "sequence" | "reactive_sequence" | "selector" | "reactive_selector" | "race" | "after" => {
            reject_args(node)?;
            let body = expand_children(require_children(node)?, path)?;
            Ok(quote!(.#node_kind(|__b| #body)))
        }
        "random_selector" | "random_sequence" => {
            let args = require_args(node)?;
            let body = expand_children(require_children(node)?, path)?;
            Ok(quote!(.#node_kind(#args, |__b| #body)))
        }
        "parallel" | "mem_parallel" => {
            let args = require_args(node)?;
            let body = expand_children(require_children(node)?, path)?;
            Ok(quote!(.#node_kind(#args, |__b| #body)))
        }
        "inverter" | "always_succeed" | "always_fail" | "until_success" | "until_failure"
        | "run_once" => {
            reject_args(node)?;
            let child = require_single_child(node)?;
            let child_call = expand_node(child, path)?;
            Ok(quote!(.#node_kind(|__b| __b #child_call)))
        }
        "repeat"
        | "retry"
        | "cooldown"
        | "timeout"
        | "limiter"
        | "throttle"
        | "guard"
        | "probability"
        | "while_do"
        | "on_change"
        | "expr_guard"
        | "expr_while_do"
        | "on_condition_change"
        | "on_event"
        | "on_broadcast_event"
        | "on_any_broadcast_event"
        | "delay"
        | "retry_backoff"
        | "cooldown_on_failure"
        | "cooldown_on_any"
        | "cooldown_with_trigger"
        | "entry_action"
        | "exit_action"
        | "status_map"
        | "scoped"
        | "contract"
        | "identified"
        | "precondition"
        | "failure_if"
        | "success_if"
        | "skip_if"
        | "while_true"
        | "only_if"
        | "on_start" => {
            let args = require_args(node)?;
            let child = require_single_child(node)?;
            let child_call = expand_node(child, path)?;
            Ok(quote!(.#node_kind(#args, |__b| __b #child_call)))
        }
        other => Err(syn::Error::new(
            node.kind.span(),
            unknown_node_message(other),
        )),
    }
}

fn unknown_node_message(other: &str) -> String {
    match nearest_node_name(other) {
        Some(candidate) => {
            format!("unknown behavior tree node `{other}`; did you mean `{candidate}`?")
        }
        None => format!("unknown behavior tree node `{other}`"),
    }
}

fn nearest_node_name(input: &str) -> Option<&'static str> {
    const NODE_NAMES: &[&str] = &[
        "action",
        "condition",
        "wait",
        "set_value",
        "raw",
        "try_action",
        "async_action",
        "async_sequence",
        "async_fallback",
        "async_parallel",
        "async_parallel_with_thresholds",
        "async_race",
        "async_timeout",
        "wait_until",
        "wait_for_event",
        "wait_for_any_event",
        "wait_for_any_broadcast_event",
        "wait_for_broadcast_event",
        "wait_for_key_change",
        "switch",
        "switch_with_default",
        "weighted_random_selector",
        "weighted_random_sequence",
        "utility_selector",
        "compare",
        "compare_keys",
        "emit_event",
        "emit_command",
        "emit_command_with",
        "publish_broadcast_event",
        "log",
        "log_with_level",
        "expr_condition",
        "expr_wait_until",
        "expr_set_value",
        "expr_script",
        "simple_parallel",
        "subtree",
        "succeed",
        "fail",
        "always_running",
        "noop",
        "expr_if_then_else",
        "if_then_else",
        "sequence",
        "reactive_sequence",
        "selector",
        "reactive_selector",
        "race",
        "after",
        "random_selector",
        "random_sequence",
        "parallel",
        "mem_parallel",
        "inverter",
        "always_succeed",
        "always_fail",
        "until_success",
        "until_failure",
        "run_once",
        "repeat",
        "retry",
        "cooldown",
        "timeout",
        "limiter",
        "throttle",
        "guard",
        "probability",
        "while_do",
        "on_change",
        "expr_guard",
        "expr_while_do",
        "on_condition_change",
        "on_event",
        "on_broadcast_event",
        "on_any_broadcast_event",
        "delay",
        "retry_backoff",
        "cooldown_on_failure",
        "cooldown_on_any",
        "cooldown_with_trigger",
        "entry_action",
        "exit_action",
        "status_map",
        "scoped",
        "contract",
        "identified",
        "precondition",
        "failure_if",
        "success_if",
        "skip_if",
        "while_true",
        "only_if",
        "on_start",
    ];
    let mut best: Option<(&'static str, usize)> = None;
    for candidate in NODE_NAMES {
        let distance = edit_distance(input, candidate);
        if distance > 3 {
            continue;
        }
        if best.is_none_or(|(_, best_distance)| distance < best_distance) {
            best = Some((candidate, distance));
        }
    }
    best.map(|(name, _)| name)
}

fn edit_distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0usize; right.len() + 1];
    for (i, left_char) in left.iter().enumerate() {
        current[0] = i + 1;
        for (j, right_char) in right.iter().enumerate() {
            let substitution = previous[j] + usize::from(left_char != right_char);
            let insertion = current[j] + 1;
            let deletion = previous[j + 1] + 1;
            current[j + 1] = substitution.min(insertion).min(deletion);
        }
        core::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

fn expand_children(children: &[Node], path: &TokenStream2) -> syn::Result<TokenStream2> {
    let mut expression = quote!(__b);
    for child in children {
        let call = expand_node(child, path)?;
        expression = quote!(#expression #call);
    }
    Ok(expression)
}

fn require_args(node: &Node) -> syn::Result<TokenStream2> {
    match &node.args {
        Some(args) if !args.is_empty() => Ok(args.clone()),
        _ => Err(syn::Error::new(
            node.kind.span(),
            format!("`{}` requires arguments in parentheses", node.kind),
        )),
    }
}

fn reject_args(node: &Node) -> syn::Result<()> {
    if node.args.as_ref().is_some_and(|args| !args.is_empty()) {
        return Err(syn::Error::new(
            node.kind.span(),
            format!("`{}` does not take arguments", node.kind),
        ));
    }
    Ok(())
}

fn require_children(node: &Node) -> syn::Result<&[Node]> {
    match &node.children {
        Some(children) => Ok(children),
        None => Err(syn::Error::new(
            node.kind.span(),
            format!("`{}` requires a `{{ ... }}` body", node.kind),
        )),
    }
}

fn reject_children(node: &Node) -> syn::Result<()> {
    if node.children.is_some() {
        return Err(syn::Error::new(
            node.kind.span(),
            format!("`{}` is a leaf and cannot have a body", node.kind),
        ));
    }
    Ok(())
}

fn require_single_child(node: &Node) -> syn::Result<&Node> {
    let children = require_children(node)?;
    if children.len() != 1 {
        return Err(syn::Error::new(
            node.kind.span(),
            format!(
                "`{}` requires exactly one child, found {}",
                node.kind,
                children.len()
            ),
        ));
    }
    Ok(&children[0])
}

fn playact_path() -> TokenStream2 {
    match crate_name("playact") {
        Ok(FoundCrate::Itself) => quote!(crate),
        Ok(FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, Span::call_site());
            quote!(::#ident)
        }
        Err(_) => quote!(::playact),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_bt_node_suggests_the_nearest_known_name() {
        let node: Node = syn::parse_str("cooldownn").expect("parse node");
        let error = expand_node(&node, &quote!(::playact)).expect_err("unknown node");
        let message = error.to_string();
        assert!(message.contains("did you mean `cooldown`"), "{message}");

        let node: Node = syn::parse_str("totally_unknown_node").expect("parse node");
        let error = expand_node(&node, &quote!(::playact)).expect_err("unknown node");
        assert!(!error.to_string().contains("did you mean"));
    }

    #[test]
    fn decorator_child_count_error_reports_the_actual_count() {
        let node: Node = syn::parse_str("inverter { succeed(), fail() }").expect("parse decorator");
        let error = expand_node(&node, &quote!(::playact)).expect_err("too many children");
        let message = error.to_string();
        assert!(
            message.contains("requires exactly one child, found 2"),
            "{message}"
        );
    }

    #[test]
    fn blackboard_state_reports_structural_errors() {
        let input: DeriveInput = syn::parse_quote! {
            enum State { A }
        };
        let error = blackboard_state::expand(input).expect_err("enum rejected");
        assert!(error.to_string().contains("named fields"));

        let input: DeriveInput = syn::parse_quote! {
            struct State(u32);
        };
        let error = blackboard_state::expand(input).expect_err("tuple struct rejected");
        assert!(error.to_string().contains("named fields"));

        let input: DeriveInput = syn::parse_quote! {
            struct State<T> {
                value: T,
            }
        };
        let error = blackboard_state::expand(input).expect_err("generics rejected");
        assert!(error.to_string().contains("generic"));
    }

    #[test]
    fn blackboard_state_reports_attribute_and_key_errors() {
        let input: DeriveInput = syn::parse_quote! {
            #[blackboard(prefix = "")]
            struct State {
                value: u32,
            }
        };
        let error = blackboard_state::expand(input).expect_err("empty prefix");
        assert!(error.to_string().contains("prefix cannot be empty"));

        let input: DeriveInput = syn::parse_quote! {
            #[blackboard(unknown = "x")]
            struct State {
                value: u32,
            }
        };
        let error = blackboard_state::expand(input).expect_err("unknown option");
        assert!(
            error
                .to_string()
                .contains("unknown #[blackboard(...)] option")
        );

        let input: DeriveInput = syn::parse_quote! {
            #[blackboard(prefix = "combat")]
            struct State {
                #[blackboard(rename = "same")]
                first: u32,
                #[blackboard(rename = "same")]
                second: u32,
            }
        };
        let error = blackboard_state::expand(input).expect_err("duplicate key");
        assert!(error.to_string().contains("duplicate BlackboardState key"));
    }
}
