//! Reality-check verdict tests: a deterministic 100-trial random-noise grid
//! must be rejected, assumptions cannot be omitted, and the report is frozen
//! as Rust v2 golden JSON.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

use std::fs;
use std::path::PathBuf;

use ap_backtest::{
    Annualization, CostStressResult, CpcvConfig, RealityCheckAssumptions, RealityCheckCheckCode,
    RealityCheckCheckStatus, RealityCheckEvidence, RealityCheckInput, RealityCheckReport,
    RealityCheckVerdict, StudyRequest, cscv_pbo, deflated_sharpe_ratio, evaluate_reality_check,
    run_reality_check_with,
};
use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FROZEN_NOW: i64 = 1_767_225_600_000;
const V2_SOURCE_TAG: &str = "algopal-v2-rust";
const FUNCTION: &str = "runRealityCheck";
const BASE_FEE_BPS: f64 = 4.0;
const BASE_SLIPPAGE_BPS: f64 = 3.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenParams {
    strategy_id: StrategyId,
    initial_capital: f64,
    fee_bps: f64,
    slippage_bps: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RealityCheckFixtureInput {
    dataset: String,
    params: GoldenParams,
    cpcv: CpcvConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RealityCheckFixture {
    schema: u64,
    source_tag: String,
    function: String,
    input: RealityCheckFixtureInput,
    output: RealityCheckReport,
}

#[derive(Debug, Deserialize)]
struct BacktestReferenceFixture {
    output: BacktestReferenceOutput,
}

#[derive(Debug, Deserialize)]
struct BacktestReferenceOutput {
    symbol: String,
    timeframe: Timeframe,
    provider: ProviderId,
}

#[test]
fn reality_check_flags_noise() {
    let mut rng = Rng::new(0x5EED_C0DE_1007_2026);
    // 100 independent candidate trials, each scored on 12 out-of-sample slices.
    let performance: Vec<Vec<f64>> = (0..100)
        .map(|_| (0..12).map(|_| rng.normal() * 0.02).collect())
        .collect();
    let pbo = cscv_pbo(&performance)
        .expect("symmetric noise matrix is valid")
        .pbo;

    // The observed path is pure zero-mean noise; every candidate pays the base
    // round-trip cost on every bar, so the edge is negative before stress and
    // worse at 2x and 3x fees+slippage.
    let gross: Vec<f64> = (0..480).map(|_| rng.normal() * 0.01).collect();
    let trial_sharpes: Vec<f64> = (0..100)
        .map(|_| {
            let sample: Vec<f64> = (0..120)
                .map(|_| rng.normal() * 0.01 - 2.0 * (BASE_FEE_BPS + BASE_SLIPPAGE_BPS) / 10_000.0)
                .collect();
            sharpe(&sample)
        })
        .collect();
    let net_stress: Vec<Vec<f64>> = [1.0, 2.0, 3.0]
        .into_iter()
        .map(|multiplier| {
            let drag = 2.0 * multiplier * (BASE_FEE_BPS + BASE_SLIPPAGE_BPS) / 10_000.0;
            gross.iter().map(|value| value - drag).collect()
        })
        .collect();
    let stats = deflated_sharpe_ratio(&net_stress[0], &trial_sharpes)
        .expect("noise return path is statistically valid");
    let cost_stress: Vec<CostStressResult> = [1.0, 2.0, 3.0]
        .into_iter()
        .zip(&net_stress)
        .map(|(multiplier, returns)| CostStressResult {
            multiplier,
            fee_bps: BASE_FEE_BPS * multiplier,
            slippage_bps: BASE_SLIPPAGE_BPS * multiplier,
            total_return_pct: compounded_return_pct(returns),
            sharpe_ratio: sharpe(returns) * 8760.0_f64.sqrt(),
            max_drawdown_pct: max_drawdown_pct(returns),
            total_trades: 240,
        })
        .collect();

    let evidence = RealityCheckEvidence {
        trial_count: 100,
        pbo,
        psr: stats.psr,
        dsr: stats.dsr,
        avg_in_sample_sharpe: stats.expected_max_sharpe * 8760.0_f64.sqrt(),
        avg_out_of_sample_sharpe: cost_stress[0].sharpe_ratio,
        combined_oos_return_pct: cost_stress[0].total_return_pct,
        oos_observations: net_stress[0].len(),
        min_track_record_length: stats.min_track_record_length,
        cost_stress,
    };
    let input = RealityCheckInput {
        symbol: "NOISE/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        assumptions: RealityCheckAssumptions {
            trial_count: 100,
            fee_multipliers: [1.0, 2.0, 3.0],
            cpcv: CpcvConfig::default(),
            base_fee_bps: BASE_FEE_BPS,
            base_slippage_bps: BASE_SLIPPAGE_BPS,
        },
        evidence,
        generated_at: Timestamp::from_millisecond(FROZEN_NOW).unwrap(),
    };

    let report = evaluate_reality_check(&input).expect("noise evidence evaluates");
    assert_eq!(report.verdict, RealityCheckVerdict::Fail);
    assert!(
        report
            .reason_codes
            .contains(&RealityCheckCheckCode::OverfittingPbo),
        "noise PBO should warn or fail: {}",
        report.pbo
    );
    assert!(
        report
            .reason_codes
            .contains(&RealityCheckCheckCode::DeflatedSharpe),
        "noise DSR should fail: {}",
        report.dsr
    );
    assert!(
        report
            .reason_codes
            .contains(&RealityCheckCheckCode::CostStressDouble),
        "a noise strategy must not survive 2x costs"
    );
    let logged = serde_json::to_value(&report).expect("report serializes");
    assert_eq!(logged["assumptions"]["trialCount"], 100);
    assert_eq!(
        logged["assumptions"]["feeMultipliers"],
        serde_json::json!([1.0, 2.0, 3.0])
    );
    assert_eq!(logged["verdict"], "FAIL");
    assert_eq!(logged["suggestedAction"], "REJECT");

    let mut missing = serde_json::to_value(&input.assumptions).expect("assumptions serialize");
    missing.as_object_mut().unwrap().remove("trialCount");
    assert!(
        serde_json::from_value::<RealityCheckAssumptions>(missing).is_err(),
        "trialCount is a required field"
    );
    let mut missing_fees = serde_json::to_value(&input.assumptions).expect("assumptions serialize");
    missing_fees
        .as_object_mut()
        .unwrap()
        .remove("feeMultipliers");
    assert!(
        serde_json::from_value::<RealityCheckAssumptions>(missing_fees).is_err(),
        "feeMultipliers is a required field"
    );
    let mut wrong_count = input.clone();
    wrong_count.assumptions.trial_count = 99;
    assert!(evaluate_reality_check(&wrong_count).is_err());
    let mut missing_stress = input.clone();
    missing_stress.evidence.cost_stress.pop();
    assert!(evaluate_reality_check(&missing_stress).is_err());
}

#[test]
fn reality_check_pass_requires_every_criterion() {
    let stress = |multiplier: f64, total_return_pct: f64, sharpe_ratio: f64| CostStressResult {
        multiplier,
        fee_bps: BASE_FEE_BPS * multiplier,
        slippage_bps: BASE_SLIPPAGE_BPS * multiplier,
        total_return_pct,
        sharpe_ratio,
        max_drawdown_pct: 6.0,
        total_trades: 40,
    };
    let mut input = RealityCheckInput {
        symbol: "EDGE/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        assumptions: RealityCheckAssumptions {
            trial_count: 9,
            fee_multipliers: [1.0, 2.0, 3.0],
            cpcv: CpcvConfig::default(),
            base_fee_bps: BASE_FEE_BPS,
            base_slippage_bps: BASE_SLIPPAGE_BPS,
        },
        evidence: RealityCheckEvidence {
            trial_count: 9,
            pbo: 0.05,
            psr: 0.98,
            dsr: 0.96,
            avg_in_sample_sharpe: 2.0,
            avg_out_of_sample_sharpe: 1.4,
            combined_oos_return_pct: 12.0,
            oos_observations: 2_994,
            min_track_record_length: Some(400.0),
            cost_stress: vec![
                stress(1.0, 12.0, 1.4),
                stress(2.0, 9.0, 1.1),
                stress(3.0, 6.0, 0.8),
            ],
        },
        generated_at: Timestamp::from_millisecond(FROZEN_NOW).unwrap(),
    };
    let report = evaluate_reality_check(&input).expect("passing evidence evaluates");
    assert_eq!(report.verdict, RealityCheckVerdict::Pass);
    assert_eq!(
        report.suggested_action,
        ap_backtest::RealityCheckAction::ProceedToPaper
    );
    assert!(report.reason_codes.is_empty());
    assert_eq!(
        report.checks.len(),
        report
            .checks
            .iter()
            .filter(|check| check.status == RealityCheckCheckStatus::Pass)
            .count()
    );

    // Triple costs no longer clear, but double costs do: WARN, never PASS.
    input.evidence.cost_stress[2] = stress(3.0, -1.0, -0.1);
    let warned = evaluate_reality_check(&input).expect("warn evidence evaluates");
    assert_eq!(warned.verdict, RealityCheckVerdict::Warn);
    assert!(
        warned
            .reason_codes
            .contains(&RealityCheckCheckCode::CostStressTriple)
    );
}

#[test]
fn btc_1h_reality_check() {
    run_fixture("btc_1h");
}

#[test]
fn spy_1h_reality_check() {
    run_fixture("spy_1h");
}

#[test]
#[ignore = "regenerates Rust v2 Reality-Check golden fixtures under fixtures/golden/research"]
fn bless_reality_check_fixtures() {
    for dataset in ["btc_1h", "spy_1h"] {
        let fixture = compute_fixture(dataset);
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/golden/research")
            .join(format!("{dataset}__reality_check.json"));
        let pretty = serde_json::to_string_pretty(&fixture).expect("fixture serializes");
        fs::write(&path, format!("{pretty}\n")).expect("fixture write succeeds");
    }
}

fn run_fixture(dataset: &str) {
    let fixture = read_fixture(dataset);
    assert_eq!(fixture.schema, 1);
    assert_eq!(fixture.source_tag, V2_SOURCE_TAG);
    assert_eq!(fixture.function, FUNCTION);
    assert_eq!(fixture.input.dataset, dataset);
    assert_eq!(fixture.input.params.strategy_id, StrategyId::EmaCrossover);
    assert_eq!(fixture.input.cpcv, CpcvConfig::default());

    let output = &fixture.output;
    assert_eq!(output.assumptions.trial_count, 9);
    assert_eq!(output.assumptions.fee_multipliers, [1.0, 2.0, 3.0]);
    assert_eq!(output.assumptions.cpcv, CpcvConfig::default());
    assert_eq!(output.assumptions.base_fee_bps, BASE_FEE_BPS);
    assert_eq!(output.assumptions.base_slippage_bps, BASE_SLIPPAGE_BPS);
    assert_eq!(output.cost_stress.len(), 3);
    for (offset, stress) in output.cost_stress.iter().enumerate() {
        assert_eq!(stress.multiplier, offset as f64 + 1.0);
        assert_eq!(stress.fee_bps, BASE_FEE_BPS * stress.multiplier);
        assert_eq!(stress.slippage_bps, BASE_SLIPPAGE_BPS * stress.multiplier);
        assert!(stress.total_return_pct.is_finite());
        assert!(stress.sharpe_ratio.is_finite());
        assert!(stress.max_drawdown_pct.is_finite());
    }
    assert_eq!(output.checks.len(), 8);
    assert_eq!(output.generated_at.as_millisecond(), FROZEN_NOW);
    let base_stress = &output.cost_stress[0];
    assert!(
        (base_stress.total_return_pct - output.combined_oos_return_pct).abs()
            <= 1.0e-9 * output.combined_oos_return_pct.abs().max(1.0),
        "1x stress replay must match the CPCV out-of-sample path"
    );
    let triggered: Vec<RealityCheckCheckCode> = output
        .checks
        .iter()
        .filter(|check| check.status != RealityCheckCheckStatus::Pass)
        .map(|check| check.code)
        .collect();
    assert_eq!(output.reason_codes, triggered);

    let recomputed = compute_fixture(dataset);
    // The file itself, not `fixture`: a typed read drops fields it does not know.
    let expected = GoldenFixtures::new()
        .read_json(&fixture_path(dataset))
        .expect("recorded fixture is JSON");
    let actual = serde_json::to_value(&recomputed).expect("recomputed fixture is JSON");
    assert_json_parity(&expected, &actual, "$");
}

fn fixture_path(dataset: &str) -> PathBuf {
    PathBuf::from(format!("research/{dataset}__reality_check.json"))
}

fn read_fixture(dataset: &str) -> RealityCheckFixture {
    let relative = fixture_path(dataset);
    GoldenFixtures::new()
        .read_typed(&relative)
        .unwrap_or_else(|error| panic!("{}: {error}", relative.display()))
}

fn compute_fixture(dataset: &str) -> RealityCheckFixture {
    let loaded = DatasetFixtures::new()
        .load(dataset)
        .expect("frozen dataset loads");
    let reference: BacktestReferenceFixture = GoldenFixtures::new()
        .read_typed(&PathBuf::from(format!(
            "backtest/{dataset}__ema_crossover.json.gz"
        )))
        .expect("reference backtest fixture loads");
    let params = GoldenParams {
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: BASE_FEE_BPS,
        slippage_bps: BASE_SLIPPAGE_BPS,
    };
    let request = StudyRequest {
        symbol: reference.output.symbol,
        timeframe: reference.output.timeframe,
        strategy_id: params.strategy_id,
        initial_capital: params.initial_capital,
        fee_bps: params.fee_bps,
        slippage_bps: params.slippage_bps,
    };
    let generated_at = Timestamp::from_millisecond(FROZEN_NOW).expect("valid frozen instant");
    let config = CpcvConfig::default();
    let annualization = Annualization::reference(request.timeframe);
    let output = run_reality_check_with(
        &request,
        &loaded.candles,
        reference.output.provider,
        generated_at,
        &config,
        &annualization,
    )
    .expect("Reality-Check study runs on the frozen dataset");

    RealityCheckFixture {
        schema: 1,
        source_tag: V2_SOURCE_TAG.to_owned(),
        function: FUNCTION.to_owned(),
        input: RealityCheckFixtureInput {
            dataset: dataset.to_owned(),
            params,
            cpcv: config,
        },
        output,
    }
}

fn assert_json_parity(expected: &Value, actual: &Value, path: &str) {
    match (expected, actual) {
        (Value::Object(expected_map), Value::Object(actual_map)) => {
            assert_eq!(
                expected_map.len(),
                actual_map.len(),
                "{path}: object key count"
            );
            for (key, expected_value) in expected_map {
                let actual_value = actual_map
                    .get(key)
                    .unwrap_or_else(|| panic!("{path}.{key}: missing on actual side"));
                assert_json_parity(expected_value, actual_value, &format!("{path}.{key}"));
            }
        }
        (Value::Array(expected_items), Value::Array(actual_items)) => {
            assert_eq!(
                expected_items.len(),
                actual_items.len(),
                "{path}: array length"
            );
            for (index, (expected_item, actual_item)) in
                expected_items.iter().zip(actual_items).enumerate()
            {
                assert_json_parity(expected_item, actual_item, &format!("{path}[{index}]"));
            }
        }
        (Value::Number(expected_number), Value::Number(actual_number)) => {
            if let (Some(expected_int), Some(actual_int)) =
                (expected_number.as_i64(), actual_number.as_i64())
            {
                assert_eq!(expected_int, actual_int, "{path}: integer");
            } else {
                let expected_float = expected_number.as_f64().expect("number is f64");
                let actual_float = actual_number.as_f64().expect("number is f64");
                let tolerance = (1e-9 * expected_float.abs().max(actual_float.abs())).max(1e-12);
                assert!(
                    (expected_float - actual_float).abs() <= tolerance,
                    "{path}: expected {expected_float}, got {actual_float}"
                );
            }
        }
        _ => assert_eq!(expected, actual, "{path}: value"),
    }
}

fn sharpe(returns: &[f64]) -> f64 {
    if returns.len() < 2 {
        return 0.0;
    }
    let count = returns.len() as f64;
    let mean = returns.iter().sum::<f64>() / count;
    let variance = returns
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / (count - 1.0);
    let standard_deviation = variance.max(0.0).sqrt();
    if standard_deviation > 0.0 {
        mean / standard_deviation
    } else {
        0.0
    }
}

fn compounded_return_pct(returns: &[f64]) -> f64 {
    let terminal = returns
        .iter()
        .fold(1.0_f64, |equity, value| equity * (1.0 + value));
    (terminal - 1.0) * 100.0
}

fn max_drawdown_pct(returns: &[f64]) -> f64 {
    let mut equity = 1.0_f64;
    let mut peak = 1.0_f64;
    let mut worst = 0.0_f64;
    for value in returns {
        equity *= 1.0 + value;
        peak = peak.max(equity);
        if peak > 0.0 {
            worst = worst.max((peak - equity) / peak * 100.0);
        }
    }
    worst
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn unit(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        let bits = x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        bits as f64 / (1_u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        let mut u1 = self.unit();
        while u1 <= 1.0e-12 {
            u1 = self.unit();
        }
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}
