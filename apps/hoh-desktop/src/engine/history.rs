//! Reassemble one oversized event before exposing a history page to any desktop caller.
use hoh_protocol::{SessionEvent, SessionEventFragment, SessionEventsResult};
use serde_json::{Value, json};

const INVALID: &str = "Invalid conversation history fragment.";

pub(super) fn read(
    mut params: Value,
    mut request: impl FnMut(Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let session_id = params["sessionId"].as_str().ok_or(INVALID)?.to_owned();
    let after = params["afterSeq"].as_i64().unwrap_or(-1);
    let tail = params["tail"].as_bool().unwrap_or(false);
    params["fragmentOffset"] = json!(0);
    let result = request(params)?;
    if result.get("fragment").is_none() {
        return Ok(result);
    }
    let mut page: SessionEventsResult = serde_json::from_value(result).map_err(|_| INVALID)?;
    let first = page.fragment.take().ok_or(INVALID)?;
    let seq = i64::try_from(first.seq).map_err(|_| INVALID)?;
    if seq <= after
        || page.next_seq != after
        || !page.events.is_empty()
        || page.has_more.is_none() != tail
    {
        return Err(INVALID.into());
    }
    let total = first.total_bytes;
    let checksum = first.sha256.clone().ok_or(INVALID)?;
    let mut fragment = first;
    let mut encoded = String::new();
    loop {
        if fragment.seq != seq as u64
            || fragment.offset != encoded.len()
            || fragment.total_bytes != total
            || fragment.text.is_empty()
            || fragment.text.len() > total.saturating_sub(encoded.len())
        {
            return Err(INVALID.into());
        }
        encoded.push_str(&fragment.text);
        if encoded.len() == total {
            break;
        }
        // Forward cursor pins the event even when the tail grows during this read.
        let response = request(json!({
            "sessionId": session_id, "limit": 1, "afterSeq": seq - 1,
            "fragmentOffset": encoded.len(),
        }))?;
        let next: SessionEventsResult = serde_json::from_value(response).map_err(|_| INVALID)?;
        if !next.events.is_empty() || next.next_seq != seq - 1 {
            return Err(INVALID.into());
        }
        fragment = next.fragment.ok_or(INVALID)?;
    }
    if SessionEventFragment::checksum(&encoded) != checksum {
        return Err(INVALID.into());
    }
    let event: SessionEvent = serde_json::from_str(&encoded).map_err(|_| INVALID)?;
    if event.seq != seq as u64 {
        return Err(INVALID.into());
    }
    page.events.push(event);
    page.next_seq = seq;
    serde_json::to_value(page).map_err(|_| INVALID.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_or_changed_fragments_never_become_a_successful_page() {
        let prefix = r#"{"type":"tool/result","seq":0,"time":15,"data":"#;
        let correct = format!("{prefix}1}}");
        let split = prefix.len();
        for (offset, text) in [(0, "1}"), (split, ""), (split, "2}")] {
            let mut requests = 0;
            let result = read(json!({"sessionId":"a","limit":10}), |_| {
                requests += 1;
                assert!(requests <= 2, "a malformed fragment must stop the read");
                let first = requests == 1;
                Ok(json!({"nextSeq":-1,"hasMore":false,"events":[],"fragment":{
                    "seq":0,"offset":if first {0} else {offset},"totalBytes":correct.len(),
                    "sha256":SessionEventFragment::checksum(&correct),
                    "text":if first {prefix} else {text},
                }}))
            });
            assert!(result.is_err());
        }
    }
}
