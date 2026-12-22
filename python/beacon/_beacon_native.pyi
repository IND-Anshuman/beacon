# Type stubs for the Rust extension module. Use the wrappers in `beacon`
# instead of calling these directly; their signatures may change.
# The engine (JSON, tool calls, streams) lives in beacon_stream._native.
from typing import Any, Optional

VERSION: str

def unicode_version() -> str: ...
def template(source: str, variables: dict[str, Any], escape: str, strict: bool) -> str: ...
def template_variables(source: str) -> list[str]: ...
def to_canonical_json(value: Any) -> str: ...
def extract_citations(text: str, kinds: list[str]) -> list[dict[str, Any]]: ...
def detect_injection(text: str, policy: str) -> list[dict[str, Any]]: ...
def scan_arguments(arguments: Any, policy: str) -> list[dict[str, Any]]: ...
class CompiledSchema:
    def __init__(self, schema: Any, dialect: str = "beacon", assert_formats: bool = False) -> None: ...

def validate_schema(instance: Any, schema: Any, dialect: str = "beacon", assert_formats: bool = False) -> None: ...
def schema_errors(
    instance: Any, schema: Any, dialect: str = "beacon", assert_formats: bool = False
) -> list[dict[str, str]]: ...
def normalize(
    text: str,
    form: Optional[str],
    strip_accents: bool,
    lowercase: bool,
    remove_control: bool,
    remove_zero_width: bool,
    collapse_whitespace: bool,
    preserve_newlines: bool,
    strip: bool,
) -> str: ...
def hash_content(value: Any, length: int) -> str: ...
def redact(
    text: str,
    policy: str,
    exclude: list[str],
    patterns: list[tuple[str, str]],
    terms: list[tuple[str, list[str]]],
    replacement: str,
) -> str: ...
def detect_pii(
    text: str,
    policy: str,
    exclude: list[str],
    patterns: list[tuple[str, str]],
    terms: list[tuple[str, list[str]]],
) -> list[dict[str, Any]]: ...
def retry_classify(
    type_names: list[str],
    status: Optional[int],
    retry_after: Optional[str],
    retry_after_ms: Optional[str],
    attempt: int,
    max_attempts: int,
    base_delay_ms: int,
    max_delay_ms: int,
    jitter_percent: int,
    jitter_key: str,
) -> tuple[bool, str, int, int]: ...
def retry_backoff_ms(
    attempt: int,
    max_attempts: int,
    base_delay_ms: int,
    max_delay_ms: int,
    jitter_percent: int,
    jitter_key: str,
) -> int: ...

class RedactStream:
    def __init__(
        self,
        policy: str,
        exclude: list[str],
        patterns: list[tuple[str, str]],
        terms: list[tuple[str, list[str]]],
        replacement: str,
        max_secret_len: int,
    ) -> None: ...
    def feed(self, chunk: str) -> str: ...
    def close(self) -> str: ...
    @property
    def closed(self) -> bool: ...
    @property
    def buffered_chars(self) -> int: ...
    @property
    def finalized_chars(self) -> int: ...
