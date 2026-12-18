---
name: "clean-old-logs"
description: "Deletes .log files in the logs folder older than a number of days, after the user approves. Use it to clear old log files."
disable-model-invocation: true
argument-hint: "[days]"
---

# Clean old logs

Deletes .log files in the logs folder older than a number of days, after the user approves. Use it to clear old log files.

## Inputs

Arguments: $ARGUMENTS (in order: days). Use the default for any that are missing.

- `days`: default 14

## Rules

- Only delete files whose names end in .log.
- Before any command listed under Checkpoints, stop and wait for the user's approval.

## Steps

1. List the files directly inside the logs folder last modified more than {days} days ago.
2. Delete the old .log files with `rm`, naming each one.

## Checkpoints

- Before `rm *`: summarize what you did and wait for approval.

## Done when

Every old .log file in the logs folder is deleted and the rest are untouched.
