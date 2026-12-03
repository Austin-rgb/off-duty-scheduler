//! Solver-independent mixed-integer model plus the integration layer to the
//! MILP backend.
//!
//! OR-Tools CP-SAT has no maintained Rust binding, so the scheduling model is
//! expressed once in this small `Model` type (variables, linear constraints,
//! tagged objective terms) and handed to a Rust-compatible MILP solver through
//! `good_lp`: the pure-Rust `microlp` by default, or HiGHS with
//! `--features highs`.  `solve` is the only function that touches the backend,
//! so swapping solvers means editing this file only.

use std::collections::BTreeMap;
use std::time::Instant;

use good_lp::constraint::{eq, geq, leq};
use good_lp::{variable, Expression, ProblemVariables, Solution as LpSolution, SolverModel, Variable};

#[cfg(feature = "highs")]
use good_lp::highs as lp_backend;
#[cfg(not(feature = "highs"))]
use good_lp::microlp as lp_backend;

use crate::error::{Result, SchedulerError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VarId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sense {
    Le,
    Ge,
    Eq,
}

#[derive(Debug, Clone)]
struct VarDef {
    lb: f64,
    ub: f64,
    integer: bool,
}

#[derive(Debug, Clone)]
pub struct LinearConstraint {
    pub terms: Vec<(VarId, f64)>,
    pub sense: Sense,
    pub rhs: f64,
}

#[derive(Debug, Default)]
pub struct Model {
    vars: Vec<VarDef>,
    constraints: Vec<LinearConstraint>,
    objective: Vec<(&'static str, VarId, f64)>,
}

impl Model {
    /// Integer variable in `[lb, ub]` (use `[0,1]` for binaries, `[v,v]` to fix).
    pub fn add_int(&mut self, lb: f64, ub: f64) -> VarId {
        self.vars.push(VarDef { lb, ub, integer: true });
        VarId(self.vars.len() - 1)
    }

    pub fn add_cont(&mut self, lb: f64, ub: f64) -> VarId {
        self.vars.push(VarDef { lb, ub, integer: false });
        VarId(self.vars.len() - 1)
    }

    pub fn add_constraint(&mut self, terms: Vec<(VarId, f64)>, sense: Sense, rhs: f64) {
        self.constraints.push(LinearConstraint { terms, sense, rhs });
    }

    /// Add `coef * var` to the (minimised) objective under a named category.
    pub fn add_objective(&mut self, category: &'static str, var: VarId, coef: f64) {
        if coef != 0.0 {
            self.objective.push((category, var, coef));
        }
    }

    pub fn num_vars(&self) -> usize {
        self.vars.len()
    }

    pub fn num_constraints(&self) -> usize {
        self.constraints.len()
    }

    /// Objective value per category for a given assignment.
    pub fn breakdown(&self, values: &[f64]) -> BTreeMap<String, f64> {
        let mut out: BTreeMap<String, f64> = BTreeMap::new();
        for (cat, v, c) in &self.objective {
            *out.entry((*cat).to_string()).or_insert(0.0) += c * values[v.0];
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct SolveResult {
    values: Vec<f64>,
    pub objective: f64,
    pub breakdown: BTreeMap<String, f64>,
    pub millis: u64,
}

impl SolveResult {
    pub fn value(&self, v: VarId) -> f64 {
        self.values[v.0]
    }

    /// True when an integer/binary variable is set.
    pub fn is_set(&self, v: VarId) -> bool {
        self.values[v.0] > 0.5
    }
}

pub fn backend_name() -> &'static str {
    if cfg!(feature = "highs") {
        "highs"
    } else {
        "microlp"
    }
}

fn linear(terms: &[(VarId, f64)], vars: &[Variable]) -> Expression {
    let mut e = Expression::with_capacity(terms.len());
    for (v, c) in terms {
        e += *c * vars[v.0];
    }
    e
}

pub fn solve(model: &Model) -> Result<SolveResult> {
    let started = Instant::now();
    let mut pv = ProblemVariables::new();
    let mut vars: Vec<Variable> = Vec::with_capacity(model.vars.len());
    for d in &model.vars {
        let mut def = variable().min(d.lb).max(d.ub);
        if d.integer {
            def = def.integer();
        }
        vars.push(pv.add(def));
    }

    let mut objective = Expression::with_capacity(model.objective.len());
    for (_, v, c) in &model.objective {
        objective += *c * vars[v.0];
    }

    let mut problem = pv.minimise(objective).using(lp_backend);
    for c in &model.constraints {
        let lhs = linear(&c.terms, &vars);
        let con = match c.sense {
            Sense::Le => leq(lhs, c.rhs),
            Sense::Ge => geq(lhs, c.rhs),
            Sense::Eq => eq(lhs, c.rhs),
        };
        problem = problem.with(con);
    }

    let solution = problem
        .solve()
        .map_err(|e| SchedulerError::Solver(e.to_string()))?;
    let values: Vec<f64> = vars.iter().map(|v| solution.value(*v)).collect();
    let breakdown = model.breakdown(&values);
    let objective_value = breakdown.values().sum();
    Ok(SolveResult {
        values,
        objective: objective_value,
        breakdown,
        millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_cheaper_of_two_exclusive_options() {
        let mut m = Model::default();
        let x = m.add_int(0.0, 1.0);
        let y = m.add_int(0.0, 1.0);
        m.add_constraint(vec![(x, 1.0), (y, 1.0)], Sense::Le, 1.0);
        m.add_objective("test", x, -1.0);
        m.add_objective("test", y, -2.0);
        let r = solve(&m).unwrap();
        assert!(!r.is_set(x));
        assert!(r.is_set(y));
        assert!((r.objective + 2.0).abs() < 1e-6);
    }

    #[test]
    fn reports_infeasible_model() {
        let mut m = Model::default();
        let x = m.add_int(0.0, 1.0);
        m.add_constraint(vec![(x, 1.0)], Sense::Ge, 2.0);
        assert!(solve(&m).is_err());
    }

    #[test]
    fn fixed_variable_is_respected() {
        let mut m = Model::default();
        let x = m.add_int(1.0, 1.0);
        m.add_objective("test", x, 5.0);
        let r = solve(&m).unwrap();
        assert!(r.is_set(x));
    }
}
