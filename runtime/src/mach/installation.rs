use super::{
    plist15, xpc, Mach, HEADER_SIZE, NDR, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT,
};
use crate::macho::word;
use crate::vm::Vm;
use plist::{Dictionary, Value};
use pqcpu::mem::Memory;
use std::collections::HashMap;
use std::io::Cursor;

const SERVICE: &[u8] = b"com.apple.mobile.installd";
const INSTALL_MESSAGE: u32 = 0xac7450;
const PLIST_KEY: &[u8] = b"ECF19A18-7AA6-4141-B4DC-A2E5123B2B5C\0\0\0\0";
const XPC_HEADER_SIZE: usize = 20 + PLIST_KEY.len() + 8;
const MAX_XPC_PLIST_SIZE: usize = 65_536;

pub(super) struct Installation {
    manager: u32,
    channels: HashMap<u32, u32>,
    applications: Dictionary,
}

impl Installation {
    pub(super) fn owns(&self, port: u32) -> bool {
        self.manager == port || self.channels.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, name: u32) {
        self.channels
            .retain(|server, receiver| *server != name && *receiver != name);
    }

    fn answer(&self, request: Value) -> Result<Value, u32> {
        let request = request.as_dictionary().ok_or(SEND_INVALID_DATA)?;
        let string = |text: &str| Value::String(text.to_owned());
        let response = |key: &str, value: Value| {
            Value::Dictionary([(key.to_owned(), value)].into_iter().collect())
        };
        match request.get("Command").and_then(Value::as_string) {
            Some("SetCapabilities")
                if request
                    .get("Capabilities")
                    .and_then(Value::as_dictionary)
                    .is_some() =>
            {
                return Ok(response("Status", string("Complete")));
            }
            Some("Lookup") => (),
            _ => return Ok(response("Error", string("UnsupportedCommand"))),
        }
        let defaults = Dictionary::new();
        let options = match request.get("ClientOptions") {
            None => &defaults,
            Some(value) => match value.as_dictionary() {
                Some(options) => options,
                None => return Ok(response("Error", string("InvalidArgument"))),
            },
        };
        let kind = options.get("ApplicationType").map(Value::as_string);
        let attribute = options.get("Attribute").map(Value::as_string);
        let fields = options.get("ReturnAttributes").map(Value::as_array);
        if kind == Some(None)
            || attribute == Some(None)
            || fields == Some(None)
            || fields
                .flatten()
                .is_some_and(|fields| fields.iter().any(|field| field.as_string().is_none()))
        {
            return Ok(response("Error", string("InvalidArgument")));
        }

        let mut result = Dictionary::new();
        for (identifier, info) in &self.applications {
            let info = info.as_dictionary().ok_or(SEND_INVALID_DATA)?;
            if let Some(kind) = kind.flatten() {
                if kind != "Any"
                    && info.get("ApplicationType").and_then(Value::as_string) != Some(kind)
                {
                    continue;
                }
            }
            if attribute
                .flatten()
                .is_some_and(|name| !info.get(name).is_some_and(truthy))
            {
                continue;
            }
            let record = if let Some(fields) = fields.flatten() {
                fields
                    .iter()
                    .filter_map(|field| {
                        let name = field.as_string()?;
                        Some((name.to_owned(), info.get(name)?.clone()))
                    })
                    .collect()
            } else {
                info.clone()
            };
            result.insert(identifier.to_owned(), Value::Dictionary(record));
        }
        Ok(Value::Dictionary(
            [
                ("Status".to_owned(), string("Complete")),
                ("LookupResult".to_owned(), Value::Dictionary(result)),
            ]
            .into_iter()
            .collect(),
        ))
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Boolean(value) => *value,
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Dictionary(value) => !value.is_empty(),
        Value::Data(value) => !value.is_empty(),
        Value::Integer(value) => value.as_unsigned() != Some(0),
        Value::Real(value) => *value != 0.0,
        _ => true,
    }
}

impl Mach {
    pub(crate) fn install_mobile_installation(&mut self, applications: Dictionary) -> Option<()> {
        let manager = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), manager);
        self.installation = Some(Installation {
            manager,
            channels: HashMap::new(),
            applications,
        });
        Some(())
    }

    /// Answers later lookups with this inventory, after an application was added or removed.
    pub(crate) fn set_installed_applications(&mut self, applications: Dictionary) {
        if let Some(installation) = &mut self.installation {
            installation.applications = applications;
        }
    }

    pub(super) fn installation_message(
        &mut self,
        destination: u32,
        request: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, local, id) = (word(request, 0), word(request, 12), word(request, 20));
        let data = &request[HEADER_SIZE..];
        let service = self.installation.as_ref().ok_or(SEND_INVALID_DEST)?;
        if local != 0 {
            return Err(SEND_INVALID_DATA);
        }
        if destination == service.manager {
            return match (bits, id) {
                (0x80000013, xpc::CONNECT) => self.open_installation_channel(data),
                (0x80000013, INSTALL_MESSAGE) => self.installation_legacy(data, memory, vm),
                _ => Err(SEND_INVALID_DATA),
            };
        }
        if (bits, id) != (0x13, xpc::MESSAGE) {
            return Err(SEND_INVALID_DATA);
        }
        let receiver = *service
            .channels
            .get(&destination)
            .ok_or(SEND_INVALID_DEST)?;
        self.installation_queue_ready(receiver)?;
        let request = plist15::decode(xpc_data(data)?).map_err(|_| SEND_INVALID_DATA)?;
        let response = service.answer(request)?;
        let payload = plist15::encode(&response).map_err(|_| SEND_INVALID_DATA)?;
        let body = xpc_message(&payload)?;
        self.enqueue_guest(receiver, xpc::packet(receiver, id, 17, false, &body));
        Ok(())
    }

    fn open_installation_channel(&mut self, data: &[u8]) -> Result<(), u32> {
        let (server, receiver) = self.open_xpc_channel(data)?;
        self.installation
            .as_mut()
            .unwrap()
            .channels
            .insert(server, receiver);
        Ok(())
    }

    fn installation_legacy(
        &mut self,
        data: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        if data.len() != 40
            || word(data, 0) != 2
            || data[12] > 1
            || data[13] != 1
            || data[15] != 1
            || data[26..28] != [17, 0]
            || data[28..36] != NDR
        {
            return Err(SEND_INVALID_DATA);
        }
        let (source, size, receiver) = (word(data, 4), word(data, 8), word(data, 16));
        if !(1..=crate::bsd::MAX_IO).contains(&size)
            || size != word(data, 36)
            || !self.send_rights.contains_key(&receiver)
        {
            return Err(SEND_INVALID_DATA);
        }
        self.installation_queue_ready(receiver)?;
        let mut bytes = vec![0; size as usize];
        if !memory.read_raw(source, &mut bytes) {
            return Err(SEND_INVALID_DATA);
        }
        let request = Value::from_reader(Cursor::new(bytes)).map_err(|_| SEND_INVALID_DATA)?;
        let response = self
            .installation
            .as_ref()
            .ok_or(SEND_INVALID_DEST)?
            .answer(request)?;
        let mut bytes = Vec::new();
        response
            .to_writer_binary(&mut bytes)
            .map_err(|_| SEND_INVALID_DATA)?;
        let length = u32::try_from(bytes.len()).map_err(|_| SEND_INVALID_DATA)?;
        let address = vm.allocate(memory, length, 3).map_err(|_| SEND_TIMED_OUT)?;
        if !memory.write_raw(address, &bytes) {
            let _ = vm.deallocate(memory, address, length);
            return Err(SEND_INVALID_DATA);
        }
        if data[12] != 0 {
            let _ = vm.deallocate(memory, source, size);
        }
        let mut body: Vec<_> = [2u32, address, length]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        body.extend([1, 1, 0, 1]);
        body.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 0]);
        body.extend(NDR);
        body.extend(length.to_le_bytes());
        self.enqueue(
            receiver,
            xpc::packet(receiver, INSTALL_MESSAGE, 17, true, &body),
        );
        Ok(())
    }

    fn installation_queue_ready(&self, port: u32) -> Result<(), u32> {
        let queue = self.replies.get(&port).ok_or(SEND_INVALID_DEST)?;
        if queue.messages.len() >= queue.queue_limit {
            return Err(SEND_TIMED_OUT);
        }
        Ok(())
    }
}

fn xpc_data(message: &[u8]) -> Result<&[u8], u32> {
    if !(XPC_HEADER_SIZE..=XPC_HEADER_SIZE + MAX_XPC_PLIST_SIZE).contains(&message.len())
        || word(message, 0) != xpc::MAGIC
        || word(message, 4) != 3
        || word(message, 8) != 0xf000
        || word(message, 12) as usize != message.len() - 16
        || word(message, 16) != 1
        || &message[20..20 + PLIST_KEY.len()] != PLIST_KEY
        || word(message, XPC_HEADER_SIZE - 8) != 0x8000
    {
        return Err(SEND_INVALID_DATA);
    }
    let size = word(message, XPC_HEADER_SIZE - 4) as usize;
    if size == 0
        || size > MAX_XPC_PLIST_SIZE
        || XPC_HEADER_SIZE + size.next_multiple_of(4) != message.len()
    {
        return Err(SEND_INVALID_DATA);
    }
    Ok(&message[XPC_HEADER_SIZE..XPC_HEADER_SIZE + size])
}

pub(super) fn xpc_message(value: &[u8]) -> Result<Vec<u8>, u32> {
    if !(1..=MAX_XPC_PLIST_SIZE).contains(&value.len()) {
        return Err(SEND_INVALID_DATA);
    }
    let length = XPC_HEADER_SIZE + value.len().next_multiple_of(4);
    let mut body: Vec<_> = [xpc::MAGIC, 3, 0xf000, (length - 16) as u32, 1]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    body.extend(PLIST_KEY);
    body.extend(0x8000u32.to_le_bytes());
    body.extend((value.len() as u32).to_le_bytes());
    body.extend(value);
    body.resize(length, 0);
    Ok(body)
}
