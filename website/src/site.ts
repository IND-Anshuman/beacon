/** Site-wide constants. */
export const SITE = {
  name: 'llm-beacon',
  /** PyPI distribution name ("beacon" is taken); the import name is `beacon`. */
  pypi: 'llm-beacon',
  version: '2.0.0',
  tagline: 'Turn messy LLM output into validated, testable data.',
  description:
    'llm-beacon fixes the glue around your LLM calls: JSON wrapped in prose, tool calls in half a dozen formats, secrets in logs, and code you cannot test. Strict JSON extraction, tool-call parsing, schema validation, PII and secret redaction, streaming and snapshot tests, with the same output in Python, JavaScript, Rust and C.',
  repoUrl: process.env.PUBLIC_REPO_URL || 'https://github.com/IND-Anshuman/beacon',
};

/** Prefix an internal path with the configured base (for GitHub Pages project sites). */
export function url(path: string): string {
  const base = import.meta.env.BASE_URL.replace(/\/$/, '');
  return `${base}/${path.replace(/^\//, '')}`;
}
