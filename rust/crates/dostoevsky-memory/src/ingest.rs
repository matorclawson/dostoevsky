use crate::event::EventV1;
use crate::retrieval::{Retrieval, TopicEvent};

/// Deliver a decoded event using the domain obtained from its transport topic.
pub fn consume<R: Retrieval>(
    index: &mut R,
    topic_domain: String,
    event: EventV1,
) -> Result<(), R::Error> {
    index.append(TopicEvent {
        domain: topic_domain,
        event,
    })
}
