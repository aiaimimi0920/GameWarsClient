//! VFS 单段 Range 解析。
use crate::engine::EngineError;

pub fn parse_single_http_range(
    header: Option<&str>,
    total_size: u64,
) -> Result<Option<(u64, u64)>, EngineError> {
    let Some(raw) = header else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some(spec) = trimmed.strip_prefix("bytes=") else {
        return Err(EngineError::RangeNotSatisfiable { total_size });
    };
    if spec.contains(',') || total_size == 0 {
        return Err(EngineError::RangeNotSatisfiable { total_size });
    }
    let Some((left, right)) = spec.split_once('-') else {
        return Err(EngineError::RangeNotSatisfiable { total_size });
    };
    if left.is_empty() {
        let suffix: u64 = right
            .parse()
            .map_err(|_| EngineError::RangeNotSatisfiable { total_size })?;
        if suffix == 0 {
            return Err(EngineError::RangeNotSatisfiable { total_size });
        }
        let start = total_size.saturating_sub(suffix);
        Ok(Some((start, total_size - 1)))
    } else {
        let start: u64 = left
            .parse()
            .map_err(|_| EngineError::RangeNotSatisfiable { total_size })?;
        if start >= total_size {
            return Err(EngineError::RangeNotSatisfiable { total_size });
        }
        let end: u64 = if right.is_empty() {
            total_size - 1
        } else {
            let parsed_end = right
                .parse::<u64>()
                .map_err(|_| EngineError::RangeNotSatisfiable { total_size })?;
            if parsed_end < start {
                return Err(EngineError::RangeNotSatisfiable { total_size });
            }
            parsed_end.min(total_size - 1)
        };
        Ok(Some((start, end)))
    }
}
