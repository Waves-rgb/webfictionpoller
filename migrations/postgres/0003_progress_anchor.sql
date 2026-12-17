-- Where the reader is in a chapter, beyond the fraction: the first words of
-- the passage in view. They still name the place when a change of type size
-- has moved every line, which the fraction alone does not. Only the reader
-- that measured the fraction beside it writes one; anything else that moves
-- a chapter's progress lets the anchor go with it.
ALTER TABLE chapters ADD COLUMN progress_anchor TEXT;
