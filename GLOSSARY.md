# CSP Scout

CSP Scout collects browser security reports and application errors per project, groups them into issues and tells people when something matters.

## Alerting

**Integration**:
A target that alert messages go to: an ntfy topic, a webhook or a list of email addresses. Set up by an admin, usable in all projects or only in some.
_Avoid_: channel, destination, notifier

**Alert rule**:
A condition in one project (a trigger, a filter and a severity) that sends a message to one or more integrations when it is met.
_Avoid_: alert (for the rule), subscription

**Alert**:
One message produced by an alert rule.
_Avoid_: notification, event (for the message)

**Delivery**:
One attempt history of sending one message to one integration, with its status (pending, sent, failed).
_Avoid_: send, dispatch

**Digest**:
A delivery that collects the alerts for one email integration over a fixed number of minutes and sends them as one email.
_Avoid_: batch, summary

**Recipient**:
An email address an admin entered on an email integration. Not tied to a user account.
_Avoid_: subscriber, user (for the address)
