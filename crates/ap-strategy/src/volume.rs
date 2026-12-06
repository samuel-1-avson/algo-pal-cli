//! Order-flow strategies: OBV/CMF/MFI accumulation with HMA location.

use crate::dispatcher::{BarContext, value_at};
use crate::signal::StrategySignal;

/// `smart_money_flow`: rising OBV plus positive money flow above VWAP and HMA.
pub(crate) fn smart_money_flow(context: &BarContext<'_>) -> StrategySignal {
    let cmf = context.value(&context.snapshot.cmf20);
    let mfi = context.value(&context.snapshot.mfi14);
    let previous_mfi = context.previous_value(&context.snapshot.mfi14);
    let obv = context.value(&context.snapshot.obv);
    // Reference: `i >= 5 ? obv[i - 5] : obv[i - 1]`.
    let previous_obv = if context.index >= 5 {
        value_at(&context.snapshot.obv, context.index - 5)
    } else {
        context.previous_value(&context.snapshot.obv)
    };
    let hma = context.value(&context.snapshot.hma20);
    let vwap = context.value(&context.snapshot.vwap);

    let obv_rising = matches!((obv, previous_obv), (Some(now), Some(before)) if now > before);
    let cmf_bull = cmf.is_some_and(|value| value > 0.02);
    let mfi_bull = matches!(
        (mfi, previous_mfi),
        (Some(now), Some(before)) if (48.0..=78.0).contains(&now) && now >= before - 1.5
    );
    let price_confirmed = vwap.is_none_or(|average| context.candle.close >= average)
        && hma.is_none_or(|average| context.candle.close >= average);

    if obv_rising && (cmf_bull || mfi_bull) && price_confirmed {
        return StrategySignal::Buy;
    }

    let distribution = cmf.is_some_and(|value| value < -0.03);
    let price_broken = hma.is_some_and(|average| context.candle.close < average)
        && matches!((obv, previous_obv), (Some(now), Some(before)) if now < before);
    if distribution || price_broken {
        return StrategySignal::Sell;
    }
    StrategySignal::Hold
}
