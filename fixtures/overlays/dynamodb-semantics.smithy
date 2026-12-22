$version: "2.0"

namespace antt.dynamodb

use com.amazonaws.dynamodb#TransactWriteItems
use com.amazonaws.dynamodb#TransactGetItems
use com.amazonaws.dynamodb#PutItem
use com.amazonaws.dynamodb#UpdateItem
use com.amazonaws.dynamodb#DeleteItem
use com.amazonaws.dynamodb#GetItem
use com.amazonaws.dynamodb#BatchWriteItem
use com.amazonaws.dynamodb#BatchGetItem
use com.amazonaws.dynamodb#Query
use com.amazonaws.dynamodb#Scan

// Custom DynamoDB behavioral trait overlay demonstrating Smithy 2.0 `apply` statements
// compiled directly into checked AnTT semantic contracts.

apply TransactWriteItems {
    @atomic
    @isolation(level: "serializable")
    @distinctTargets
    @idempotency(
        durationSeconds: 600
        beginsAt: "completion"
    )
    @ambiguousCommit
    @sizeLimit(
        maxItemBytes: 409600
        maxRequestBytes: 4194304
        maxAggregateItemBytes: 4194304
    )
}

apply TransactGetItems {
    @atomic
    @isolation(level: "serializable")
    @distinctTargets
    @sizeLimit(
        maxItemBytes: 409600
        maxAggregateItemBytes: 4194304
    )
}

apply PutItem {
    @atomic
    @linearizable
    @ambiguousCommit
    @sizeLimit(maxItemBytes: 409600)
}

apply UpdateItem {
    @atomic
    @linearizable
    @ambiguousCommit
    @sizeLimit(maxItemBytes: 409600)
}

apply DeleteItem {
    @atomic
    @linearizable
    @ambiguousCommit
}

apply GetItem {
    @consistency(mode: "configurable")
}

apply BatchWriteItem {
    @ambiguousCommit
    @sizeLimit(
        maxItemBytes: 409600
        maxRequestBytes: 16777216
    )
}

apply BatchGetItem {
    @consistency(mode: "configurable")
    @sizeLimit(maxRequestBytes: 16777216)
}

apply Query {
    @consistency(mode: "configurable")
}

apply Scan {
    @consistency(mode: "configurable")
}
