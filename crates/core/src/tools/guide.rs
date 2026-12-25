//! How to work with Zerzura, for every client, also one that knows no skills. The texts are in [`crate::skills`].

use serde::Deserialize;
use serde_json::json;

use super::{Access, Call, Group, Output, Task, Tool, invalid};
use crate::Result;
use crate::skills::{self, FILES};

pub fn group() -> Group {
    let topics: Vec<&str> = FILES.iter().filter_map(|file| file.topic()).collect();
    Group {
        advice: "If you have not used Zerzura before, call zerzura_guide first.",
        tools: vec![
            Tool::new::<Guide>(
                "zerzura_guide",
                "Read how to work with these tools. Without a topic, the main guide.",
                json!({ "topic": { "enum": topics } }),
                &[],
            )
            .only_looks()
            .not_in_batch(),
        ],
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Guide {
    topic: Option<String>,
}

fn topics() -> String {
    let topics = FILES.iter().filter_map(|file| Some(format!("{} ({})", file.topic()?, file.title)));
    topics.collect::<Vec<_>>().join(", ")
}

impl Task for Guide {
    fn access(&self) -> Access {
        Access::Free
    }

    fn check(&self) -> Result<()> {
        match &self.topic {
            Some(topic) if skills::text(Some(topic)).is_none() => {
                Err(invalid(format!("There is no topic {topic:?}. The topics are: {}.", topics())))
            }
            _ => Ok(()),
        }
    }

    fn run(self, _call: &Call) -> Result<Output> {
        let text = skills::text(self.topic.as_deref()).unwrap_or_default();
        // The guide names its other files, and not every client can open those.
        let more = if self.topic.is_none() {
            format!("\n\nTo read one of the other files, call zerzura_guide with a topic: {}.", topics())
        } else {
            String::new()
        };
        Ok(Output::text(format!("{text}{more}")))
    }
}
