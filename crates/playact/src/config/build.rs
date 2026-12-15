//! Build logic that turns a `TreeSpec` into a `BehaviorTree`.

use core::time::Duration;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::async_action::{
    AsyncFallback, AsyncParallel, AsyncRace, AsyncSequence, AsyncTaskStarter, AsyncTimeout,
};
use crate::composite::{
    After, IfThenElse, MemParallel, Parallel, Race, RandomSelector, RandomSequence,
    ReactiveSelector, ReactiveSequence, Selector, Sequence, SimpleParallel, Threshold,
    UtilityChild, UtilitySelector, WeightedChild, WeightedRandomSelector, WeightedRandomSequence,
};
use crate::contract::SubtreeContract;
use crate::decorator::{
    AlwaysFail, AlwaysSucceed, Cooldown, Delay, EntryAction, ExitAction, Guard, Inverter, Limiter,
    OnAnyBroadcastEvent, OnBroadcastEvent, OnConditionChange, OnEvent, Probability, Repeat, Retry,
    RetryBackoff, RunOnce, StatusMap, Throttle, Timeout, UntilFailure, UntilSuccess, While,
};
use crate::leaf::{AlwaysRunning, Condition, Fail, Log, Noop, Succeed, Wait, WaitUntil};
use crate::node::{BoxedNode, IdentifiedNode};
use crate::precondition::{PreconditionedNode, Preconditions, Predicate};
use crate::scope::ScopedSubtree;
use crate::tree::{BehaviorTree, Named};

use super::error::{ConfigBuildError, ConfigBuildErrorKind};
use super::registry::NodeRegistry;
use super::{
    BuildLimits, CURRENT_VERSION, IncludeResolver, PreconditionActionSpec, PreconditionExprSpec,
    SpecNode, TreeSpec,
};

impl TreeSpec {
    /// Builds a behavior tree and its configured services using the registry;
    /// returns an error if the configuration contains `include`.
    ///
    /// All parameters are deserialized at build time. Unknown registered names,
    /// invalid params, an unsupported version, or an invalid threshold all
    /// return a [`ConfigBuildError`] carrying a path. The build is bounded by
    /// [`BuildLimits::default`].
    pub fn build<W: 'static>(
        &self,
        registry: &NodeRegistry<W>,
    ) -> Result<BehaviorTree<W>, ConfigBuildError> {
        self.build_with_limits(registry, BuildLimits::default())
    }

    /// Builds with explicit [`BuildLimits`]; returns an error if the
    /// configuration contains `include`.
    pub fn build_with_limits<W: 'static>(
        &self,
        registry: &NodeRegistry<W>,
        limits: BuildLimits,
    ) -> Result<BehaviorTree<W>, ConfigBuildError> {
        self.build_inner(registry, None, limits)
    }

    /// Builds a behavior tree and its configured services with an include
    /// resolver.
    ///
    /// The resolver interprets `include` paths; the engine handles version
    /// validation, cycle detection (using [`IncludeResolver::identity`] when
    /// available), depth limits, and the default [`BuildLimits`].
    pub fn build_with_resolver<W: 'static>(
        &self,
        registry: &NodeRegistry<W>,
        resolver: &dyn IncludeResolver,
    ) -> Result<BehaviorTree<W>, ConfigBuildError> {
        self.build_with_resolver_and_limits(registry, resolver, BuildLimits::default())
    }

    /// Builds with an include resolver and explicit [`BuildLimits`].
    ///
    /// The node and include budgets are shared across the root, services, and
    /// every recursively expanded include, so a small include graph cannot
    /// amplify into an unbounded build.
    pub fn build_with_resolver_and_limits<W: 'static>(
        &self,
        registry: &NodeRegistry<W>,
        resolver: &dyn IncludeResolver,
        limits: BuildLimits,
    ) -> Result<BehaviorTree<W>, ConfigBuildError> {
        self.build_inner(registry, Some(resolver), limits)
    }

    fn build_inner<'a, W: 'static>(
        &self,
        registry: &'a NodeRegistry<W>,
        resolver: Option<&'a dyn IncludeResolver>,
        limits: BuildLimits,
    ) -> Result<BehaviorTree<W>, ConfigBuildError> {
        if self.version != CURRENT_VERSION {
            return Err(
                ConfigBuildError::new(ConfigBuildErrorKind::UnsupportedVersion {
                    found: self.version,
                    supported: CURRENT_VERSION,
                })
                .at("version"),
            );
        }

        self.validate(&limits.validation()).map_err(|error| {
            let path = String::from(error.path().unwrap_or("root"));
            ConfigBuildError::new(ConfigBuildErrorKind::InvalidTree {
                message: error.to_string(),
            })
            .at(path)
        })?;

        if !self.service_timings.is_empty() && self.service_timings.len() != self.services.len() {
            return Err(ConfigBuildError::new(ConfigBuildErrorKind::InvalidTree {
                message: format!(
                    "service_timings length {} does not match services length {}",
                    self.service_timings.len(),
                    self.services.len()
                ),
            })
            .at("service_timings"));
        }

        let ctx = BuildCtx {
            registry,
            resolver,
            limits,
            depth: 0,
            stack: Vec::new(),
            seen_ids: Rc::new(RefCell::new(BTreeSet::new())),
            budget: Rc::new(RefCell::new(BuildBudget::default())),
        };
        let root = build_node(&self.root, &ctx, "root")?;
        let name = self
            .name
            .clone()
            .unwrap_or_else(|| String::from("BehaviorTree"));
        let mut tree = BehaviorTree::new(root).with_name(name);

        for (index, service) in self.services.iter().enumerate() {
            let node = build_node(service, &ctx, &format!("services[{index}]"))?;
            match self
                .service_timings
                .get(index)
                .and_then(|timing| timing.interval_ms)
            {
                Some(interval_ms) => {
                    let delay_ms = self
                        .service_timings
                        .get(index)
                        .map_or(0, |timing| timing.initial_delay_ms);
                    tree.add_service_scheduled(
                        node,
                        Duration::from_millis(interval_ms),
                        Duration::from_millis(delay_ms),
                    );
                }
                None => tree.add_service(node),
            }
        }

        if let Some((id, node_path)) = tree.duplicate_node_id_path() {
            let path = node_path.to_string();
            return Err(
                ConfigBuildError::new(ConfigBuildErrorKind::DuplicateNodeId {
                    id: String::from(id.as_str()),
                    path: path.clone(),
                })
                .at(path),
            );
        }

        Ok(tree)
    }
}

#[derive(Clone)]
struct IncludeFrame {
    path: String,
    identity: Option<PathBuf>,
}

impl IncludeFrame {
    fn matches(&self, path: &str, identity: Option<&Path>) -> bool {
        match (&self.identity, identity) {
            (Some(known), Some(candidate)) => known == candidate,
            _ => self.path == path,
        }
    }
}

#[derive(Default)]
struct BuildBudget {
    nodes: usize,
    includes: usize,
}

struct BuildCtx<'a, W: 'static> {
    registry: &'a NodeRegistry<W>,
    resolver: Option<&'a dyn IncludeResolver>,
    limits: BuildLimits,
    depth: usize,
    stack: Vec<IncludeFrame>,
    seen_ids: Rc<RefCell<BTreeSet<String>>>,
    budget: Rc<RefCell<BuildBudget>>,
}

impl<W: 'static> BuildCtx<'_, W> {
    fn charge_node(&self, path: &str) -> Result<(), ConfigBuildError> {
        let mut budget = self.budget.borrow_mut();
        budget.nodes += 1;
        if budget.nodes > self.limits.max_nodes {
            return Err(ConfigBuildError::new(ConfigBuildErrorKind::LimitExceeded {
                limit: "max_nodes",
                value: self.limits.max_nodes,
            })
            .at(path));
        }
        Ok(())
    }

    fn charge_include(&self, path: &str) -> Result<(), ConfigBuildError> {
        let mut budget = self.budget.borrow_mut();
        budget.includes += 1;
        if budget.includes > self.limits.max_includes {
            return Err(ConfigBuildError::new(ConfigBuildErrorKind::LimitExceeded {
                limit: "max_includes",
                value: self.limits.max_includes,
            })
            .at(path));
        }
        Ok(())
    }
}

fn build_node<W: 'static>(
    spec: &SpecNode,
    ctx: &BuildCtx<'_, W>,
    path: &str,
) -> Result<BoxedNode<W>, ConfigBuildError> {
    ctx.charge_node(path)?;

    match spec {
        SpecNode::Sequence { name, children } => {
            let node = Sequence::new(build_children(children, ctx, path)?);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::ReactiveSequence { name, children } => {
            let node = ReactiveSequence::new(build_children(children, ctx, path)?);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::Selector { name, children } => {
            let node = Selector::new(build_children(children, ctx, path)?);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::ReactiveSelector { name, children } => {
            let node = ReactiveSelector::new(build_children(children, ctx, path)?);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::RandomSelector {
            name,
            seed,
            children,
        } => {
            let node = RandomSelector::new(build_children(children, ctx, path)?, *seed);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::RandomSequence {
            name,
            seed,
            children,
        } => {
            let node = RandomSequence::new(build_children(children, ctx, path)?, *seed);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::WeightedRandomSequence {
            name,
            seed,
            weights,
            children,
        } => {
            let children = build_children(children, ctx, path)?;
            if !weights.is_empty() && weights.len() != children.len() {
                return Err(ConfigBuildError::new(ConfigBuildErrorKind::InvalidTree {
                    message: format!(
                        "weighted_random_sequence weights length {} does not match children length {}",
                        weights.len(),
                        children.len()
                    ),
                })
                .at(path));
            }
            let weighted = children
                .into_iter()
                .enumerate()
                .map(|(index, child)| {
                    WeightedChild::new(weights.get(index).copied().unwrap_or(1), child)
                })
                .collect();
            let node = WeightedRandomSequence::new(weighted, *seed);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::WeightedRandomSelector {
            name,
            seed,
            weights,
            children,
        } => {
            let children = build_children(children, ctx, path)?;
            if !weights.is_empty() && weights.len() != children.len() {
                return Err(ConfigBuildError::new(ConfigBuildErrorKind::InvalidTree {
                    message: format!(
                        "weighted_random_selector weights length {} does not match children length {}",
                        weights.len(),
                        children.len()
                    ),
                })
                .at(path));
            }
            let weighted = children
                .into_iter()
                .enumerate()
                .map(|(index, child)| {
                    WeightedChild::new(weights.get(index).copied().unwrap_or(1), child)
                })
                .collect();
            let node = WeightedRandomSelector::new(weighted, *seed);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::SimpleParallel {
            name,
            main,
            background,
        } => {
            let main = build_node(main, ctx, &format!("{path}.main"))?;
            let background = match background {
                Some(background) => {
                    Some(build_node(background, ctx, &format!("{path}.background"))?)
                }
                None => None,
            };
            let node = SimpleParallel::new(main, background);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::Parallel {
            name,
            success,
            failure,
            children,
        } => {
            let children = build_children(children, ctx, path)?;
            let success: Threshold = (*success).into();
            let failure: Threshold = (*failure).into();
            let node = Parallel::try_new(children, success, failure).map_err(|error| {
                ConfigBuildError::new(ConfigBuildErrorKind::InvalidThreshold(error)).at(path)
            })?;
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::Race { name, children } => {
            let node = Race::new(build_children(children, ctx, path)?);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::After { name, children } => {
            let node = After::new(build_children(children, ctx, path)?);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::MemParallel {
            name,
            success,
            failure,
            children,
        } => {
            let children = build_children(children, ctx, path)?;
            let success: Threshold = (*success).into();
            let failure: Threshold = (*failure).into();
            let node = MemParallel::try_new(children, success, failure).map_err(|error| {
                ConfigBuildError::new(ConfigBuildErrorKind::InvalidThreshold(error)).at(path)
            })?;
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::Switch {
            name,
            key,
            values,
            children,
            default,
        } => {
            let children = build_children(children, ctx, path)?;
            let default = match default {
                Some(default) => Some(build_node(default, ctx, &format!("{path}.default"))?),
                None => None,
            };
            ctx.registry
                .build_switch(key, name.as_deref(), values, children, default)
                .map_err(|error| error.at(path))
        }
        SpecNode::UtilitySelector {
            name,
            hysteresis,
            branches,
        } => {
            let mut children = Vec::with_capacity(branches.len());
            for (index, branch) in branches.iter().enumerate() {
                let score = ctx
                    .registry
                    .build_score(&branch.score, &branch.params)
                    .map_err(|error| error.at(format!("{path}.branches[{index}].score")))?;
                let child = build_node(
                    &branch.child,
                    ctx,
                    &format!("{path}.branches[{index}].child"),
                )?;
                let mut utility = UtilityChild::new(score, child);
                if let Some(curve) = branch.curve {
                    utility = utility.with_curve(curve);
                }
                if branch.weight != 1.0 {
                    utility = utility.with_weight(branch.weight);
                }
                children.push(utility);
            }
            let node = UtilitySelector::new(children).with_hysteresis(*hysteresis);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::IfThenElse {
            name,
            condition,
            params,
            then_branch,
            else_branch,
        } => {
            let predicate = ctx
                .registry
                .build_predicate(condition, params)
                .map_err(|error| error.at(path))?;
            let then_branch = build_node(then_branch, ctx, &format!("{path}.then"))?;
            let else_branch = build_node(else_branch, ctx, &format!("{path}.else"))?;
            Ok(Box::new(with_name(
                IfThenElse::new(predicate, then_branch, else_branch),
                name,
            )))
        }
        SpecNode::Inverter { name, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(Inverter::new(child), name)))
        }
        SpecNode::AlwaysSucceed { name, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(AlwaysSucceed::new(child), name)))
        }
        SpecNode::AlwaysFail { name, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(AlwaysFail::new(child), name)))
        }
        SpecNode::Repeat { name, times, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(Repeat::new(*times, child), name)))
        }
        SpecNode::Retry {
            name,
            max_attempts,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(Retry::new(*max_attempts, child), name)))
        }
        SpecNode::UntilSuccess { name, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(UntilSuccess::new(child), name)))
        }
        SpecNode::UntilFailure { name, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(UntilFailure::new(child), name)))
        }
        SpecNode::Probability {
            name,
            chance,
            seed,
            child,
        } => {
            if !chance.is_finite() || !(0.0..=1.0).contains(chance) {
                return Err(ConfigBuildError::new(ConfigBuildErrorKind::InvalidTree {
                    message: format!("probability chance must be in [0, 1], got {chance}"),
                })
                .at(path));
            }
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(
                Probability::new(*chance, *seed, child),
                name,
            )))
        }
        SpecNode::While {
            name,
            condition,
            params,
            child,
        } => {
            let predicate = ctx
                .registry
                .build_predicate(condition, params)
                .map_err(|error| error.at(path))?;
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(While::new(predicate, child), name)))
        }
        SpecNode::Guard {
            name,
            condition,
            params,
            child,
        } => {
            let predicate = ctx
                .registry
                .build_predicate(condition, params)
                .map_err(|error| error.at(path))?;
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(Guard::new(predicate, child), name)))
        }
        SpecNode::Preconditioned {
            name,
            failure_if,
            success_if,
            skip_if,
            while_true,
            only_if,
            on_start,
            child,
        } => {
            let mut preconditions = Preconditions::new();
            preconditions = apply_precondition_field(
                preconditions,
                PreconditionSlot::FailureIf,
                failure_if.as_deref(),
                "failure_if",
                path,
                ctx.registry,
            )?;
            preconditions = apply_precondition_field(
                preconditions,
                PreconditionSlot::SuccessIf,
                success_if.as_deref(),
                "success_if",
                path,
                ctx.registry,
            )?;
            preconditions = apply_precondition_field(
                preconditions,
                PreconditionSlot::SkipIf,
                skip_if.as_deref(),
                "skip_if",
                path,
                ctx.registry,
            )?;
            preconditions = apply_precondition_field(
                preconditions,
                PreconditionSlot::WhileTrue,
                while_true.as_deref(),
                "while_true",
                path,
                ctx.registry,
            )?;
            preconditions = apply_precondition_field(
                preconditions,
                PreconditionSlot::OnlyIf,
                only_if.as_deref(),
                "only_if",
                path,
                ctx.registry,
            )?;
            if let Some(spec) = on_start {
                let hook = match spec.as_ref() {
                    PreconditionActionSpec::Script(script) => ctx
                        .registry
                        .build_expr_script(script, None)
                        .map_err(|error| error.at(format!("{path}.on_start")))?,
                    PreconditionActionSpec::Registered { action, params } => ctx
                        .registry
                        .build_action(action, params, Vec::new())
                        .map_err(|error| error.at(format!("{path}.on_start")))?,
                };
                preconditions = preconditions.on_start_node(hook);
            }
            let child = build_node(child, ctx, &child_path(path))?;
            let mut node = PreconditionedNode::new(preconditions, child);
            if let Some(name) = name {
                node = node.with_name(name.clone());
            }
            Ok(Box::new(node))
        }
        SpecNode::Cooldown {
            name,
            duration_ms,
            trigger,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            let node =
                Cooldown::new(Duration::from_millis(*duration_ms), child).with_trigger(*trigger);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::Timeout {
            name,
            duration_ms,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(
                Timeout::new(Duration::from_millis(*duration_ms), child),
                name,
            )))
        }
        SpecNode::Limiter { name, max, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(Limiter::new(*max, child), name)))
        }
        SpecNode::Throttle {
            name,
            window_ms,
            max,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(
                Throttle::new(Duration::from_millis(*window_ms), *max, child),
                name,
            )))
        }
        SpecNode::Wait { name, duration_ms } => {
            let node = Wait::new(Duration::from_millis(*duration_ms));
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::WaitUntil {
            name,
            condition,
            params,
        } => {
            let predicate = ctx
                .registry
                .build_predicate(condition, params)
                .map_err(|error| error.at(path))?;
            let node = WaitUntil::new("WaitUntil", predicate);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::WaitForEvent { name, event } => ctx
            .registry
            .build_event(event, name.as_deref())
            .map_err(|error| error.at(path)),
        SpecNode::WaitForAnyEvent { name, events } => ctx
            .registry
            .build_wait_for_any_event(events, name.as_deref())
            .map_err(|error| error.at(path)),
        SpecNode::WaitForBroadcastEvent { name, event } => ctx
            .registry
            .build_broadcast_event(event, name.as_deref())
            .map_err(|error| error.at(path)),
        SpecNode::WaitForAnyBroadcastEvent { name, events } => ctx
            .registry
            .build_wait_for_any_broadcast_event(events, name.as_deref())
            .map_err(|error| error.at(path)),
        SpecNode::WaitForKeyChange { name, key } => ctx
            .registry
            .build_wait_for_change(key, name.as_deref())
            .map_err(|error| error.at(path)),
        SpecNode::EmitEvent { name, event, value } => ctx
            .registry
            .build_emit_event(event, name.as_deref(), value)
            .map_err(|error| error.at(path)),
        SpecNode::EmitCommand { name, key, value } => ctx
            .registry
            .build_emit_command(key, name.as_deref(), value)
            .map_err(|error| error.at(path)),
        SpecNode::PublishBroadcastEvent { name, event, value } => ctx
            .registry
            .build_publish_broadcast_event(event, name.as_deref(), value)
            .map_err(|error| error.at(path)),
        SpecNode::Log {
            name,
            level,
            message,
        } => {
            let node = Log::<W>::new("Log", message.clone()).with_level(*level);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::Succeed { name } => Ok(Box::new(with_name(Succeed::<W>::new(), name))),
        SpecNode::Fail { name } => Ok(Box::new(with_name(Fail::<W>::new(), name))),
        SpecNode::AlwaysRunning { name } => {
            Ok(Box::new(with_name(AlwaysRunning::<W>::new(), name)))
        }
        SpecNode::Noop { name } => Ok(Box::new(with_name(Noop::<W>::new(), name))),
        SpecNode::OnChange { name, key, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            ctx.registry
                .build_watch(key, name.as_deref(), child)
                .map_err(|error| error.at(path))
        }
        SpecNode::OnConditionChange {
            name,
            condition,
            params,
            child,
        } => {
            let predicate = ctx
                .registry
                .build_predicate(condition, params)
                .map_err(|error| error.at(path))?;
            let child = build_node(child, ctx, &child_path(path))?;
            let node = OnConditionChange::new(predicate, child);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::OnEvent { name, event, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            ctx.registry
                .build_on_event(event, name.as_deref(), child)
                .map_err(|error| error.at(path))
        }
        SpecNode::OnBroadcastEvent { name, event, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            ctx.registry
                .build_on_broadcast_event(event, name.as_deref(), child)
                .map_err(|error| error.at(path))
        }
        SpecNode::OnAnyBroadcastEvent {
            name,
            events,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            ctx.registry
                .build_on_any_broadcast_event(events, name.as_deref(), child)
                .map_err(|error| error.at(path))
        }
        SpecNode::Delay {
            name,
            duration_ms,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            let node = Delay::new(Duration::from_millis(*duration_ms), child);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::RetryBackoff {
            name,
            max_attempts,
            initial_delay_ms,
            max_delay_ms,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            let initial = Duration::from_millis(*initial_delay_ms);
            let max = max_delay_ms.map_or(initial, Duration::from_millis);
            let node = RetryBackoff::new(*max_attempts, initial, max, child);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::RunOnce { name, child } => {
            let child = build_node(child, ctx, &child_path(path))?;
            let node = RunOnce::new(child);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::EntryAction {
            name,
            action,
            params,
            child,
        } => {
            let action_node = ctx
                .registry
                .build_action(action, params, Vec::new())
                .map_err(|error| error.at(path))?;
            let child = build_node(child, ctx, &child_path(path))?;
            let node = EntryAction::from_node("EntryAction", action_node, child);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::ExitAction {
            name,
            action,
            params,
            child,
        } => {
            let action_node = ctx
                .registry
                .build_action(action, params, Vec::new())
                .map_err(|error| error.at(path))?;
            let child = build_node(child, ctx, &child_path(path))?;
            let node = ExitAction::from_node("ExitAction", action_node, child);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::StatusMap {
            name,
            success,
            failure,
            running,
            skipped,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            let mut node = StatusMap::new(child);
            if let Some(status) = success {
                node = node.map_success((*status).into());
            }
            if let Some(status) = failure {
                node = node.map_failure((*status).into());
            }
            if let Some(status) = running {
                node = node.map_running((*status).into());
            }
            if let Some(status) = skipped {
                node = node.map_skipped((*status).into());
            }
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::AsyncSequence { name, tasks } => {
            let steps = build_async_tasks(tasks, ctx, path)?;
            Ok(Box::new(with_name(AsyncSequence::new(steps), name)))
        }
        SpecNode::AsyncFallback { name, tasks } => {
            let steps = build_async_tasks(tasks, ctx, path)?;
            Ok(Box::new(with_name(AsyncFallback::new(steps), name)))
        }
        SpecNode::AsyncParallel {
            name,
            success,
            failure,
            tasks,
        } => {
            let steps = build_async_tasks(tasks, ctx, path)?;
            let node = AsyncParallel::try_new(steps, (*success).into(), (*failure).into())
                .map_err(|error| {
                    ConfigBuildError::new(ConfigBuildErrorKind::InvalidThreshold(error)).at(path)
                })?;
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::AsyncRace { name, tasks } => {
            let steps = build_async_tasks(tasks, ctx, path)?;
            Ok(Box::new(with_name(AsyncRace::new(steps), name)))
        }
        SpecNode::AsyncTimeout {
            name,
            duration_ms,
            task,
        } => {
            let step = ctx
                .registry
                .build_async_task(&task.task, &task.params)
                .map_err(|error| error.at(format!("{path}.task")))?;
            let node = AsyncTimeout::new(Duration::from_millis(*duration_ms), step);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::SetValue { name, key, value } => ctx
            .registry
            .build_set_value(key, name.as_deref(), value)
            .map_err(|error| error.at(path)),
        SpecNode::Compare {
            name,
            key,
            op,
            value,
        } => ctx
            .registry
            .build_compare(key, name.as_deref(), *op, value)
            .map_err(|error| error.at(path)),
        SpecNode::CompareKeys {
            name,
            left,
            right,
            op,
        } => ctx
            .registry
            .build_compare_keys(left, right, *op, name.as_deref())
            .map_err(|error| error.at(path)),
        SpecNode::ExprSetValue { name, key, expr } => ctx
            .registry
            .build_expr_set_value(key, name.as_deref(), expr)
            .map_err(|error| error.at(path)),
        SpecNode::ExprScript { name, script } => ctx
            .registry
            .build_expr_script(script, name.as_deref())
            .map_err(|error| error.at(path)),
        SpecNode::ExprCondition { name, expr } => {
            let predicate = ctx
                .registry
                .build_expr_predicate(expr)
                .map_err(|error| error.at(path))?;
            let node = Condition::new(
                name.clone()
                    .unwrap_or_else(|| String::from("ExprCondition")),
                predicate,
            );
            Ok(Box::new(node))
        }
        SpecNode::ExprGuard { name, expr, child } => {
            let predicate = ctx
                .registry
                .build_expr_predicate(expr)
                .map_err(|error| error.at(path))?;
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(Guard::new(predicate, child), name)))
        }
        SpecNode::ExprWhile { name, expr, child } => {
            let predicate = ctx
                .registry
                .build_expr_predicate(expr)
                .map_err(|error| error.at(path))?;
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(with_name(While::new(predicate, child), name)))
        }
        SpecNode::ExprWaitUntil { name, expr } => {
            let predicate = ctx
                .registry
                .build_expr_predicate(expr)
                .map_err(|error| error.at(path))?;
            let node = WaitUntil::new("ExprWaitUntil", predicate);
            Ok(Box::new(with_name(node, name)))
        }
        SpecNode::ExprIfThenElse {
            name,
            expr,
            then_branch,
            else_branch,
        } => {
            let predicate = ctx
                .registry
                .build_expr_predicate(expr)
                .map_err(|error| error.at(path))?;
            let then_branch = build_node(then_branch, ctx, &format!("{path}.then"))?;
            let else_branch = build_node(else_branch, ctx, &format!("{path}.else"))?;
            Ok(Box::new(with_name(
                IfThenElse::new(predicate, then_branch, else_branch),
                name,
            )))
        }
        SpecNode::Action { name, params } => ctx
            .registry
            .build_action(name, params, Vec::new())
            .map_err(|error| error.at(path)),
        SpecNode::Condition { name, params } => ctx
            .registry
            .build_condition(name, params, Vec::new())
            .map_err(|error| error.at(path)),
        SpecNode::TryAction { name, params } => ctx
            .registry
            .build_try_action(name, params)
            .map_err(|error| error.at(path)),
        SpecNode::AsyncAction { name, params } => ctx
            .registry
            .build_async_action(name, params)
            .map_err(|error| error.at(path)),
        SpecNode::Subtree {
            name,
            template,
            params,
            inputs,
            outputs,
            input_mappings,
            output_mappings,
        } => {
            let node = ctx
                .registry
                .build_subtree(template, params)
                .map_err(|error| error.at(path))?;
            let has_ports = !inputs.is_empty()
                || !outputs.is_empty()
                || !input_mappings.is_empty()
                || !output_mappings.is_empty();
            if has_ports {
                let scoped = build_scoped_with_ports(
                    ctx.registry,
                    path,
                    name.clone(),
                    "Subtree",
                    inputs,
                    outputs,
                    input_mappings,
                    output_mappings,
                    node,
                )?;
                Ok(Box::new(scoped))
            } else {
                match name {
                    Some(name) => Ok(Box::new(Named::new(name.clone(), node))),
                    None => Ok(node),
                }
            }
        }
        SpecNode::Custom {
            kind,
            name,
            params,
            children,
        } => {
            let children = build_children(children, ctx, path)?;
            let node = ctx
                .registry
                .build_custom(kind, params, children)
                .map_err(|error| error.at(path))?;
            match name {
                Some(name) => Ok(Box::new(Named::new(name.clone(), node))),
                None => Ok(node),
            }
        }
        SpecNode::Scoped {
            name,
            inputs,
            outputs,
            input_mappings,
            output_mappings,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            let node = build_scoped_with_ports(
                ctx.registry,
                path,
                name.clone(),
                "Scoped",
                inputs,
                outputs,
                input_mappings,
                output_mappings,
                child,
            )?;
            Ok(Box::new(node))
        }
        SpecNode::Contract {
            name,
            required,
            provided,
            child,
        } => {
            let child = build_node(child, ctx, &child_path(path))?;
            let mut node = SubtreeContract::new(
                name.clone().unwrap_or_else(|| String::from("Contract")),
                child,
            );
            for (index, key) in required.iter().enumerate() {
                let key = ctx
                    .registry
                    .resolve_contract_key(key)
                    .map_err(|error| error.at(format!("{path}.required[{index}]")))?;
                node = node.require(key);
            }
            for (index, key) in provided.iter().enumerate() {
                let key = ctx
                    .registry
                    .resolve_contract_key(key)
                    .map_err(|error| error.at(format!("{path}.provided[{index}]")))?;
                node = node.provide(key);
            }
            Ok(Box::new(node))
        }
        SpecNode::Identified { id, child } => {
            if !ctx.seen_ids.borrow_mut().insert(id.clone()) {
                return Err(
                    ConfigBuildError::new(ConfigBuildErrorKind::DuplicateNodeId {
                        id: id.clone(),
                        path: path.to_string(),
                    })
                    .at(path),
                );
            }
            let child = build_node(child, ctx, &child_path(path))?;
            Ok(Box::new(IdentifiedNode::new(id.clone(), child)))
        }
        SpecNode::Include {
            path: include_path,
            name,
        } => {
            let Some(resolver) = ctx.resolver else {
                return Err(ConfigBuildError::new(ConfigBuildErrorKind::Include {
                    path: include_path.clone(),
                    message: String::from(
                        "no include resolver configured; use TreeSpec::build_with_resolver",
                    ),
                })
                .at(path));
            };

            ctx.charge_include(path)?;

            let identity = resolver.identity(include_path);
            if ctx
                .stack
                .iter()
                .any(|frame| frame.matches(include_path, identity.as_deref()))
            {
                let chain = ctx
                    .stack
                    .iter()
                    .map(|frame| frame.path.as_str())
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(ConfigBuildError::new(ConfigBuildErrorKind::Include {
                    path: include_path.clone(),
                    message: format!("include cycle: {chain} -> {include_path}"),
                })
                .at(path));
            }

            if ctx.depth >= ctx.limits.max_include_depth {
                return Err(ConfigBuildError::new(ConfigBuildErrorKind::LimitExceeded {
                    limit: "max_include_depth",
                    value: ctx.limits.max_include_depth,
                })
                .at(path));
            }

            let included = resolver.resolve(include_path).map_err(|error| {
                ConfigBuildError::new(ConfigBuildErrorKind::Include {
                    path: include_path.clone(),
                    message: error.to_string(),
                })
                .at(path)
            })?;

            if included.version != CURRENT_VERSION {
                return Err(
                    ConfigBuildError::new(ConfigBuildErrorKind::UnsupportedVersion {
                        found: included.version,
                        supported: CURRENT_VERSION,
                    })
                    .at(include_path.clone()),
                );
            }

            included
                .validate(&ctx.limits.validation())
                .map_err(|error| {
                    ConfigBuildError::new(ConfigBuildErrorKind::Include {
                        path: include_path.clone(),
                        message: format!("included configuration: {error}"),
                    })
                    .at(path)
                })?;

            let mut stack = ctx.stack.clone();
            stack.push(IncludeFrame {
                path: include_path.clone(),
                identity,
            });
            let nested = BuildCtx {
                registry: ctx.registry,
                resolver: ctx.resolver,
                limits: ctx.limits,
                depth: ctx.depth + 1,
                stack,
                seen_ids: Rc::clone(&ctx.seen_ids),
                budget: Rc::clone(&ctx.budget),
            };
            let root = build_node(&included.root, &nested, include_path)?;
            let node_name = name.clone().unwrap_or_else(|| include_path.clone());
            Ok(Box::new(Named::new(node_name, root)))
        }
    }
}

fn build_children<W: 'static>(
    children: &[SpecNode],
    ctx: &BuildCtx<'_, W>,
    path: &str,
) -> Result<Vec<BoxedNode<W>>, ConfigBuildError> {
    children
        .iter()
        .enumerate()
        .map(|(index, child)| build_node(child, ctx, &format!("{path}.children[{index}]")))
        .collect()
}

fn child_path(path: &str) -> String {
    format!("{path}.child")
}

#[derive(Debug, Clone, Copy)]
enum PreconditionSlot {
    FailureIf,
    SuccessIf,
    SkipIf,
    WhileTrue,
    OnlyIf,
}

fn apply_precondition_field<W: 'static>(
    preconditions: Preconditions<W>,
    slot: PreconditionSlot,
    spec: Option<&PreconditionExprSpec>,
    field: &str,
    path: &str,
    registry: &NodeRegistry<W>,
) -> Result<Preconditions<W>, ConfigBuildError> {
    let Some(spec) = spec else {
        return Ok(preconditions);
    };
    apply_precondition(preconditions, slot, spec, registry)
        .map_err(|error| error.at(format!("{path}.{field}")))
}

fn apply_precondition<W: 'static>(
    preconditions: Preconditions<W>,
    slot: PreconditionSlot,
    spec: &PreconditionExprSpec,
    registry: &NodeRegistry<W>,
) -> Result<Preconditions<W>, ConfigBuildError> {
    let predicate = match spec {
        PreconditionExprSpec::Expr(source) => {
            let compiled = registry.compile_expr(source)?;
            if compiled.result_type() != crate::expr::ExprType::Bool {
                return Err(ConfigBuildError::new(
                    ConfigBuildErrorKind::InvalidExpression {
                        message: format!(
                            "precondition expression must evaluate to a boolean, found {}",
                            compiled.result_type()
                        ),
                    },
                ));
            }
            Predicate::Compiled(compiled)
        }
        PreconditionExprSpec::Registered { condition, params } => {
            Predicate::Closure(registry.build_predicate(condition, params)?)
        }
    };
    Ok(match slot {
        PreconditionSlot::FailureIf => preconditions.failure_if_predicate(predicate),
        PreconditionSlot::SuccessIf => preconditions.success_if_predicate(predicate),
        PreconditionSlot::SkipIf => preconditions.skip_if_predicate(predicate),
        PreconditionSlot::WhileTrue => preconditions.while_true_predicate(predicate),
        PreconditionSlot::OnlyIf => preconditions.only_if_predicate(predicate),
    })
}

fn build_async_tasks<W: 'static>(
    tasks: &[super::AsyncTaskStepSpec],
    ctx: &BuildCtx<'_, W>,
    path: &str,
) -> Result<Vec<AsyncTaskStarter<W>>, ConfigBuildError> {
    tasks
        .iter()
        .enumerate()
        .map(|(index, step)| {
            ctx.registry
                .build_async_task(&step.task, &step.params)
                .map_err(|error| error.at(format!("{path}.tasks[{index}]")))
        })
        .collect()
}

fn scoped_mapping_error(error: crate::error::BuildError) -> ConfigBuildError {
    match error {
        crate::error::BuildError::KeyTypeMismatch { source, target } => {
            ConfigBuildError::new(ConfigBuildErrorKind::KeyTypeMismatch {
                parent: String::from(source),
                child: String::from(target),
            })
        }
        other => ConfigBuildError::new(ConfigBuildErrorKind::InvalidTree {
            message: other.to_string(),
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_scoped_with_ports<W: 'static>(
    registry: &NodeRegistry<W>,
    path: &str,
    name: Option<String>,
    default_name: &str,
    inputs: &[String],
    outputs: &[String],
    input_mappings: &[super::KeyMappingSpec],
    output_mappings: &[super::KeyMappingSpec],
    child: BoxedNode<W>,
) -> Result<ScopedSubtree<W>, ConfigBuildError> {
    let mut node = ScopedSubtree::new(name.unwrap_or_else(|| String::from(default_name)), child);
    for (index, key) in inputs.iter().enumerate() {
        let key = registry
            .resolve_scoped_key(key)
            .map_err(|error| error.at(format!("{path}.inputs[{index}]")))?;
        node = node.input(key);
    }
    for (index, mapping) in input_mappings.iter().enumerate() {
        let mapping_path = format!("{path}.input_mappings[{index}]");
        let from = registry
            .resolve_scoped_key(&mapping.from)
            .map_err(|error| error.at(format!("{mapping_path}.from")))?;
        let to = registry
            .resolve_scoped_key(&mapping.to)
            .map_err(|error| error.at(format!("{mapping_path}.to")))?;
        node = node
            .input_mapped(from, to)
            .map_err(|error| scoped_mapping_error(error).at(mapping_path.clone()))?;
    }
    for (index, key) in outputs.iter().enumerate() {
        let key = registry
            .resolve_scoped_key(key)
            .map_err(|error| error.at(format!("{path}.outputs[{index}]")))?;
        node = node.output(key);
    }
    for (index, mapping) in output_mappings.iter().enumerate() {
        let mapping_path = format!("{path}.output_mappings[{index}]");
        let from = registry
            .resolve_scoped_key(&mapping.from)
            .map_err(|error| error.at(format!("{mapping_path}.from")))?;
        let to = registry
            .resolve_scoped_key(&mapping.to)
            .map_err(|error| error.at(format!("{mapping_path}.to")))?;
        node = node
            .output_mapped(from, to)
            .map_err(|error| scoped_mapping_error(error).at(mapping_path.clone()))?;
    }
    Ok(node)
}

fn with_name<N>(node: N, name: &Option<String>) -> N
where
    N: NamedNode,
{
    match name {
        Some(name) => node.rename(name.clone()),
        None => node,
    }
}

trait NamedNode: Sized {
    fn rename(self, name: String) -> Self;
}

macro_rules! impl_named_node {
    ($($ty:ident),* $(,)?) => {
        $(
            impl<W> NamedNode for $ty<W> {
                fn rename(self, name: String) -> Self {
                    self.with_name(name)
                }
            }
        )*
    };
}

impl_named_node!(
    Sequence,
    ReactiveSequence,
    Selector,
    ReactiveSelector,
    RandomSelector,
    WeightedRandomSelector,
    RandomSequence,
    WeightedRandomSequence,
    Parallel,
    Race,
    After,
    MemParallel,
    UtilitySelector,
    SimpleParallel,
    AsyncSequence,
    AsyncFallback,
    AsyncParallel,
    AsyncRace,
    AsyncTimeout,
    IfThenElse,
    Inverter,
    AlwaysSucceed,
    AlwaysFail,
    OnConditionChange,
    Delay,
    RetryBackoff,
    RunOnce,
    EntryAction,
    ExitAction,
    StatusMap,
    Repeat,
    Retry,
    UntilSuccess,
    UntilFailure,
    Probability,
    While,
    Guard,
    Cooldown,
    Timeout,
    Limiter,
    Throttle,
    Wait,
    WaitUntil,
    Log,
    Succeed,
    Fail,
    AlwaysRunning,
    Noop,
);

impl<W, T: Send + Sync + 'static> NamedNode for OnEvent<W, T> {
    fn rename(self, name: String) -> Self {
        self.with_name(name)
    }
}

impl<W, T: Clone + Send + Sync + 'static> NamedNode for OnBroadcastEvent<W, T> {
    fn rename(self, name: String) -> Self {
        self.with_name(name)
    }
}

impl<W, T: Clone + Send + Sync + 'static> NamedNode for OnAnyBroadcastEvent<W, T> {
    fn rename(self, name: String) -> Self {
        self.with_name(name)
    }
}
