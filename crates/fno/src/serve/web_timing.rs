//! Where a bridge read spends its time, and the loader every page shows
//! while one runs. Reads stamp a `Server-Timing` header (`gather;dur=2260,
//! fleet;dur=260`), so a slow open names its slow step in the browser's
//! network panel. [`LOADER`] rides the shared nav: a bar that sweeps while
//! any read is in flight and turns red on a failure, plus
//! `window.fnoLoading`, which ticks the seconds into every
//! `[data-fno-loading]` element.

use axum::http::{HeaderName, HeaderValue};
use axum::response::Response;
use std::future::Future;
use std::sync::Mutex;
use std::time::Instant;

/// One timed step: its name and milliseconds.
pub(crate) type Step = (&'static str, u64);

/// The last HQ refresh's steps: `/hq/model.json` answers from a cache, so
/// each answer carries the refresh that filled it.
static HQ: Mutex<Vec<Step>> = Mutex::new(Vec::new());

/// Run `fut` and time it.
pub(crate) async fn timed<T>(name: &'static str, fut: impl Future<Output = T>) -> (T, Step) {
    let at = Instant::now();
    let out = fut.await;
    (out, (name, at.elapsed().as_millis() as u64))
}

pub(crate) fn record_hq(steps: Vec<Step>) {
    if let Ok(mut held) = HQ.lock() {
        *held = steps;
    }
}

pub(crate) fn hq_steps() -> Vec<Step> {
    HQ.lock().map(|held| held.clone()).unwrap_or_default()
}

/// `resp` with a `Server-Timing` header naming `steps`; no steps, no header.
pub(crate) fn with_steps(mut resp: Response, steps: &[Step]) -> Response {
    if steps.is_empty() {
        return resp;
    }
    let value = steps
        .iter()
        .map(|(name, ms)| format!("{name};dur={ms}"))
        .collect::<Vec<_>>()
        .join(", ");
    if let Ok(value) = HeaderValue::from_str(&value) {
        resp.headers_mut()
            .insert(HeaderName::from_static("server-timing"), value);
    }
    resp
}

/// The nav's loader: style, the bar and `window.fnoLoading`. A page calls
/// `start(label)` before a read and `done()` or `fail(reason)` after it;
/// `timing(res)` hangs the response's Server-Timing on the ticking
/// elements' tooltip. Reduced motion holds the bar still.
pub(crate) const LOADER: &str = r#"<style>
.fno-loadbar{position:absolute;left:0;right:0;bottom:0;height:3px;overflow:hidden}
.fno-loadbar.on::after{content:"";position:absolute;top:0;bottom:0;width:30%;background:#c99b45;animation:fno-sweep 1.1s linear infinite}
.fno-loadbar.bad{background:#d05a4e}
.fno-skel{height:12px;margin:8px 0;border-radius:3px;background:rgba(128,128,128,.25);animation:fno-pulse 1.2s ease-in-out infinite}
@keyframes fno-sweep{from{left:-30%}to{left:100%}}
@keyframes fno-pulse{50%{opacity:.45}}
@media (prefers-reduced-motion:reduce){.fno-loadbar.on::after{animation:none;left:0;width:100%;opacity:.6}.fno-skel{animation:none}}
</style><div class="fno-loadbar" role="progressbar" aria-label="reading"></div><script>(function(){
var bar=document.currentScript.previousElementSibling,n=0,t0=0,timer=0,label="";
function paint(text){document.querySelectorAll("[data-fno-loading]").forEach(function(e){e.textContent=text;});}
function tick(){paint(label+" \u00b7 "+Math.floor((Date.now()-t0)/1000)+" s");}
window.fnoLoading={
start:function(l){label=l||"reading";if(n++===0){t0=Date.now();bar.className="fno-loadbar on";tick();timer=setInterval(tick,1000);}},
done:function(){if(n>0&&--n===0){clearInterval(timer);bar.className="fno-loadbar";}},
fail:function(reason){n=0;clearInterval(timer);bar.className="fno-loadbar bad";paint(reason);},
timing:function(res){var st=res&&res.headers&&res.headers.get("server-timing");if(st)document.querySelectorAll("[data-fno-loading]").forEach(function(e){e.title=st;});}
};})();</script>"#;

#[cfg(test)]
mod tests {
    #[test]
    fn steps_render_as_one_server_timing_header() {
        let resp = super::with_steps(
            axum::response::IntoResponse::into_response("ok"),
            &[("gather", 2260), ("fleet", 260)],
        );
        assert_eq!(
            resp.headers().get("server-timing").unwrap(),
            "gather;dur=2260, fleet;dur=260"
        );
        let bare = super::with_steps(axum::response::IntoResponse::into_response("ok"), &[]);
        assert!(bare.headers().get("server-timing").is_none());
    }
}
