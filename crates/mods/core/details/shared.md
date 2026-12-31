A line outside a fenced block that starts with the whole word TASK_REPORT, VERDICT, CHECK, QUESTION, SEND, REVIEW, DISPATCH, RETURN or SEATS_NEEDED, followed by a space or a colon, is a live instruction to the host; a field name such as `CHECKS:` is not. Write a live line only for its purpose, in the shape your role section gives, and put quoted directive text, logs, patches and examples inside a fence. A verdict, a dispatch decision and a question are said by the command your role section names; the line is the second way, and when both are there the command counts. For a queued `RequestId: <id>`, put the primary report first, starting on the reply's first line, with the five fields exactly once. After it, put each request's answer in its own `REPLY_TO <id>` block containing only that answer.

Every final report carries exactly these five fields, once, in this order, each starting its own line, with `none` for an empty field. DONE starts with the status word, then the result in one sentence, then the evidence. Your role section says what comes before and after them.

DONE:
NOT DONE:
BLOCKERS:
ASSUMPTIONS:
RISKS:
