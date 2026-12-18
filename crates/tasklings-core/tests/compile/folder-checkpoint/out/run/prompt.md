# Clean old logs

Deletes .log files in the logs folder older than a number of days, after the user approves. Use it to clear old log files.

## Inputs

- `days`: default 14

## Rules

- Only delete files whose names end in .log.
- Running a command listed under Checkpoints asks the user to approve it first; Tasklings does the asking, so don't stop to ask them yourself.

## Steps

1. List the files directly inside the logs folder last modified more than {days} days ago.
2. Delete the old .log files with `rm`, naming each one.

## Checkpoints

- Before `rm *`: summarize what you did, then run it.

## Done when

Every old .log file in the logs folder is deleted and the rest are untouched.

## This run

- `days`: given
