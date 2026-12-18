// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Default process-wide admission pools for REST origins.

use std::{sync::OnceLock, time::Duration};

use parking_lot::Mutex;

use super::{RateLimitConfig, RateLimiter};
use crate::core::endpoints::{Environment, Region};

struct DeploymentPool {
    origin: String,
    history: RateLimiter,
    default_policies: Vec<((Region, Environment), RateLimiter)>,
}

// The largest window in the regional default table. Retain at least this
// duration so a region joining an existing shared host has its full history
// even when the originating region's category uses a shorter window.
pub(super) const REGIONAL_HISTORY_WINDOW: Duration = Duration::from_mins(1);

impl DeploymentPool {
    fn new(origin: String, config: RateLimitConfig) -> Self {
        let history = RateLimiter::new(config);
        history.retain_history_for(REGIONAL_HISTORY_WINDOW);
        Self {
            origin,
            default_policies: Vec::new(),
            history,
        }
    }

    fn policy(
        &mut self,
        deployment: Option<(Region, Environment)>,
        config: RateLimitConfig,
    ) -> RateLimiter {
        let Some(deployment) = deployment else {
            return self.history.with_policy(config);
        };
        if let Some((_, limiter)) = self
            .default_policies
            .iter()
            .find(|(key, _)| *key == deployment)
        {
            return limiter.clone();
        }
        let limiter = self.history.with_policy(config);
        self.default_policies.push((deployment, limiter.clone()));
        limiter
    }
}

// Keep each explicitly configured REST origin's history alive even when no
// clients remain. Rebuilding a client cannot discard charged attempts or
// provider cooldown evidence. Built-in production and test deployments have
// distinct origins; custom deployments need no inferred environment metadata.
static PROCESS_POOLS: OnceLock<Mutex<Vec<DeploymentPool>>> = OnceLock::new();

impl RateLimiter {
    pub(crate) fn for_origin(
        origin: String,
        deployment: Option<(Region, Environment)>,
        config: RateLimitConfig,
    ) -> Self {
        let mut pools = PROCESS_POOLS.get_or_init(Mutex::default).lock();
        if let Some(pool) = pools.iter_mut().find(|pool| pool.origin == origin) {
            return pool.policy(deployment, config);
        }

        let mut pool = DeploymentPool::new(origin, config);
        let limiter = pool.policy(deployment, config);
        pools.push(pool);
        limiter
    }
}
