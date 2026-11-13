-- Optional model per user for their own Anthropic/OpenAI key (NULL = the built-in default).
ALTER TABLE llm_user ADD COLUMN model text CHECK (length(model) BETWEEN 1 AND 100);
