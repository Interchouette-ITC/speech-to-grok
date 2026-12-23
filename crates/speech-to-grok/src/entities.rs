//! Entity list collected from `ListEntities*Response` messages.

use esphome_native_api::parser::ProtoMessage;
use esphome_native_api::proto::DeviceInfoResponse;

/// One listed entity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entity {
    /// Native API key.
    pub key: u32,
    /// Display name.
    pub name: String,
    /// Object id from the firmware.
    pub object_id: String,
    /// Extra text such as event types or units.
    pub detail: String,
}

/// Device identity fields used by `info`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceIdentity {
    /// Host name reported by the device.
    pub name: String,
    /// MAC address string.
    pub mac_address: String,
    /// Board model.
    pub model: String,
    /// Firmware version string.
    pub esphome_version: String,
    /// Friendly name.
    pub friendly_name: String,
    /// Manufacturer string.
    pub manufacturer: String,
    /// Project name, when the firmware sets one.
    pub project_name: String,
}

impl DeviceIdentity {
    /// Copy the fields this program prints.
    #[must_use]
    pub fn from_proto(info: &DeviceInfoResponse) -> Self {
        Self {
            name: info.name.clone(),
            mac_address: info.mac_address.clone(),
            model: info.model.clone(),
            esphome_version: info.esphome_version.clone(),
            friendly_name: info.friendly_name.clone(),
            manufacturer: info.manufacturer.clone(),
            project_name: info.project_name.clone(),
        }
    }

    /// Multi-line description.
    #[must_use]
    pub fn report(&self) -> String {
        format!(
            "name: {}\nfriendly_name: {}\nmac_address: {}\nmodel: {}\nversion: {}\nmanufacturer: {}\nproject: {}",
            self.name,
            self.friendly_name,
            self.mac_address,
            self.model,
            self.esphome_version,
            self.manufacturer,
            self.project_name
        )
    }
}

/// Entities grouped by domain.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    /// Event entities, including the center button.
    pub events: Vec<Entity>,
    /// Stateless button entities.
    pub buttons: Vec<Entity>,
    /// Media players.
    pub media_players: Vec<Entity>,
    /// Number entities, including a dial when the firmware exposes one.
    pub numbers: Vec<Entity>,
    /// Select entities.
    pub selects: Vec<Entity>,
    /// Switch entities.
    pub switches: Vec<Entity>,
    /// Sensor entities.
    pub sensors: Vec<Entity>,
}

impl Catalog {
    /// Store `message` when it is an entity description.
    ///
    /// Returns false for every other message so the caller can keep it.
    pub fn push(&mut self, message: &ProtoMessage) -> bool {
        match message {
            ProtoMessage::ListEntitiesEventResponse(entity) => self.events.push(Entity {
                key: entity.key,
                name: entity.name.clone(),
                object_id: entity.object_id.clone(),
                detail: entity.event_types.join(","),
            }),
            ProtoMessage::ListEntitiesButtonResponse(entity) => self.buttons.push(row(
                &entity.object_id,
                entity.key,
                &entity.name,
                &entity.device_class,
            )),
            ProtoMessage::ListEntitiesMediaPlayerResponse(entity) => {
                self.media_players
                    .push(row(&entity.object_id, entity.key, &entity.name, ""));
            }
            ProtoMessage::ListEntitiesNumberResponse(entity) => self.numbers.push(row(
                &entity.object_id,
                entity.key,
                &entity.name,
                &entity.unit_of_measurement,
            )),
            ProtoMessage::ListEntitiesSelectResponse(entity) => self.selects.push(row(
                &entity.object_id,
                entity.key,
                &entity.name,
                &entity.options.join(","),
            )),
            ProtoMessage::ListEntitiesSwitchResponse(entity) => self.switches.push(row(
                &entity.object_id,
                entity.key,
                &entity.name,
                &entity.device_class,
            )),
            ProtoMessage::ListEntitiesSensorResponse(entity) => {
                self.sensors.push(row(
                    &entity.object_id,
                    entity.key,
                    &entity.name,
                    &entity.unit_of_measurement,
                ));
            }
            _ => return false,
        }
        true
    }

    /// First media player key, used as the speaker target.
    #[must_use]
    pub fn media_player_key(&self) -> Option<u32> {
        self.media_players.first().map(|entity| entity.key)
    }

    /// Name and object id for `key`, if it was listed.
    #[must_use]
    pub fn find(&self, key: u32) -> Option<&Entity> {
        self.events
            .iter()
            .chain(self.buttons.iter())
            .chain(self.media_players.iter())
            .chain(self.numbers.iter())
            .chain(self.selects.iter())
            .chain(self.switches.iter())
            .chain(self.sensors.iter())
            .find(|entity| entity.key == key)
    }

    /// Multi-line entity table.
    #[must_use]
    pub fn report(&self) -> String {
        let mut lines = Vec::new();
        push_lines(&mut lines, "event", &self.events);
        push_lines(&mut lines, "button", &self.buttons);
        push_lines(&mut lines, "media_player", &self.media_players);
        push_lines(&mut lines, "number", &self.numbers);
        push_lines(&mut lines, "select", &self.selects);
        push_lines(&mut lines, "switch", &self.switches);
        push_lines(&mut lines, "sensor", &self.sensors);
        lines.join("\n")
    }
}

fn row(object_id: &str, key: u32, name: &str, detail: &str) -> Entity {
    Entity {
        key,
        name: name.to_owned(),
        object_id: object_id.to_owned(),
        detail: detail.to_owned(),
    }
}

fn push_lines(lines: &mut Vec<String>, kind: &str, entities: &[Entity]) {
    for entity in entities {
        lines.push(format!(
            "{kind}\tkey={}\tname={}\tobject_id={}\tdetail={}",
            entity.key, entity.name, entity.object_id, entity.detail
        ));
    }
}

/// True when a number or sensor name looks like the rotary dial.
#[must_use]
pub fn looks_like_dial(entity: &Entity) -> bool {
    let name = entity.name.to_ascii_lowercase();
    let object_id = entity.object_id.to_ascii_lowercase();
    name.contains("dial")
        || object_id.contains("dial")
        || name.contains("rotary")
        || object_id.contains("rotary")
}
