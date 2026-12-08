//! The iced user interface. English only.
//! Owner: UI agent. Touch only files under `crates/app/src/ui/`.

use iced::widget::{button, column, container, text};
use iced::{Center, Element, Fill};

use crate::services::AppServices;

pub fn run(services: AppServices) -> iced::Result {
    iced::application(move || App::new(services.clone()), App::update, App::view)
        .title("NoFlash")
        .window_size((900.0, 600.0))
        .run()
}

struct App {
    services: AppServices,
    status: String,
}

#[derive(Debug, Clone)]
enum Message {
    LoadCatalog,
}

impl App {
    fn new(services: AppServices) -> Self {
        Self { services, status: "Choose an ISO image or download a Linux distribution.".into() }
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::LoadCatalog => {
                self.status = match self.services.catalog.releases() {
                    Ok(list) => format!("{} distributions available.", list.len()),
                    Err(err) => format!("Error: {err}"),
                };
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let content = column![
            text("NoFlash").size(36),
            text("Install Linux without a USB stick.").size(18),
            text(&self.status),
            button("Show distributions").on_press(Message::LoadCatalog),
        ]
        .spacing(16)
        .align_x(Center);

        container(content).center(Fill).into()
    }
}
