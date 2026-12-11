use super::{xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use std::collections::{BTreeMap, HashMap, HashSet};

const SERVICE: &[u8] = b"com.apple.backboard.workspaceserverconnection";
const SYSTEM_SERVICE: &[u8] = b"com.apple.backboard.systemservices";
const SPRINGBOARD: &[u8] = b"com.apple.springboard";
const NULL: [u8; 4] = xpc::NULL.to_le_bytes();

#[derive(Default)]
struct Client {
    receiver: u32,
    registered: bool,
    locked: bool,
    suspended: bool,
}

pub(crate) struct Launch {
    channel: u32,
    pub(crate) bundle: String,
    token: Vec<u8>,
}

pub(super) struct Workspace {
    manager: u32,
    /// backboardd's system services, which SpringBoard asks to end applications.
    system: u32,
    system_clients: HashSet<u32>,
    clients: HashMap<u32, Client>,
    pending: Option<Launch>,
    foreground: Option<(u32, String)>,
    retired: Option<(u32, String)>,
    /// An application SpringBoard ended while it was suspended. The host lets its process go.
    terminated: Option<String>,
    handoffs: HashMap<u32, Handoff>,
}

struct Handoff {
    channel: u32,
    reply_port: u32,
    will_resume: bool,
}

impl Workspace {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.manager
            || port == self.system
            || self.system_clients.contains(&port)
            || self.clients.contains_key(&port)
            || self.handoffs.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, port: u32) -> Vec<(u32, u32)> {
        self.system_clients.remove(&port);
        self.clients
            .retain(|channel, client| *channel != port && client.receiver != port);
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| !self.clients.contains_key(&pending.channel))
        {
            self.pending = None;
        }
        if self
            .foreground
            .as_ref()
            .is_some_and(|(channel, _)| !self.clients.contains_key(channel))
        {
            self.foreground = None;
        }
        if self
            .retired
            .as_ref()
            .is_some_and(|(channel, _)| !self.clients.contains_key(channel))
        {
            self.retired = None;
        }
        let mut closed = Vec::new();
        self.handoffs.retain(|alias, handoff| {
            let retained = *alias != port
                && handoff.reply_port != port
                && self.clients.contains_key(&handoff.channel);
            if !retained {
                closed.push((*alias, handoff.reply_port));
            }
            retained
        });
        closed
    }
}

impl Mach {
    pub(crate) fn install_workspace(&mut self) -> Option<()> {
        let manager = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), manager);
        let system = self.allocate_name()?;
        self.services.insert(SYSTEM_SERVICE.to_vec(), system);
        self.workspace = Some(Workspace {
            manager,
            system,
            system_clients: HashSet::new(),
            clients: HashMap::new(),
            pending: None,
            foreground: None,
            retired: None,
            terminated: None,
            handoffs: HashMap::new(),
        });
        Some(())
    }

    pub(super) fn workspace_message(
        &mut self,
        destination: u32,
        request: &[u8],
    ) -> Result<(), u32> {
        let (bits, local, id) = (word(request, 0), word(request, 12), word(request, 20));
        let data = &request[HEADER_SIZE..];
        if self
            .workspace
            .as_ref()
            .unwrap()
            .handoffs
            .contains_key(&destination)
        {
            if (bits, local, id) != (18, 0, xpc::REPLY) {
                return Err(SEND_INVALID_DATA);
            }
            return self.workspace_received_handoff(destination, data);
        }
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        if self.workspace.as_ref().unwrap().manager == destination {
            if (bits, local, id) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            let (channel, receiver) = self.open_xpc_channel(data)?;
            self.workspace.as_mut().unwrap().clients.insert(
                channel,
                Client {
                    receiver,
                    ..Client::default()
                },
            );
            return Ok(());
        }
        if self.workspace.as_ref().unwrap().system == destination {
            if (bits, local, id) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            // SpringBoard sends nothing that needs an answer, so its receiver is not kept.
            let (channel, _) = self.open_xpc_channel(data)?;
            self.workspace.as_mut().unwrap().system_clients.insert(channel);
            return Ok(());
        }
        if self.workspace.as_ref().unwrap().system_clients.contains(&destination) {
            if (bits, local, id) != (0x13, 0, xpc::MESSAGE) {
                return Err(SEND_INVALID_DATA);
            }
            // libxpc stops SpringBoard if this send fails, so only malformed requests fail.
            return match terminated_application(data)? {
                Some(bundle) => self.workspace_terminate(&bundle),
                None => Ok(()),
            };
        }
        let (null_send_right, data) = match (bits, local, id) {
            (0x13, 0, xpc::MESSAGE) => (false, data),
            (0x80000013, 0, xpc::MESSAGE)
                if data.starts_with(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 0]) =>
            {
                (true, &data[16..])
            }
            _ => return Err(SEND_INVALID_DATA),
        };
        let mut fields = xpc::Dictionary::from_message(data)?.fields();
        let operation = fields.remove(&b"message"[..]).ok_or(SEND_INVALID_DATA)?;
        if operation.len() != 12 || word(operation, 0) != xpc::INTEGER {
            return Err(SEND_INVALID_DATA);
        }
        let operation = i64::from_le_bytes(operation[4..].try_into().unwrap());
        let client = self
            .workspace
            .as_mut()
            .unwrap()
            .clients
            .get_mut(&destination)
            .unwrap();
        if null_send_right {
            // SpringBoard clears its alert application's port when it opens a local alert.
            if operation != 5 || !client.registered || fields.len() != 1 {
                return Err(SEND_INVALID_DATA);
            }
            let send_right = object(field(&fields, b"sendRight"), b"BKSMachSendRight")?;
            if send_right.len() == 2
                && field(&send_right, b"BKSMachSendRight_port") == xpc::MACH_SEND_RIGHT.to_le_bytes()
            {
                return Ok(());
            }
            return Err(SEND_INVALID_DATA);
        }
        if operation == 16
            && fields.len() == 1
            && field(&fields, b"bundleIdentifier") == xpc::string(SPRINGBOARD)
        {
            client.registered = true;
            return Ok(());
        }
        if !client.registered {
            return Err(SEND_INVALID_DATA);
        }
        match operation {
            1 => self.workspace_activate(destination, &fields),
            2 | 3 => {
                let suspended = operation == 2;
                let (key, class): (&[u8], &[u8]) = if suspended {
                    (
                        b"deactivationSettings",
                        b"BKSApplicationDeactivationSettings",
                    )
                } else {
                    (b"activationSettings", b"BKSApplicationActivationSettings")
                };
                optional_object(field(&fields, key), class)?;
                if client.suspended != suspended {
                    self.workspace_emit(
                        destination,
                        26,
                        &[(b"suspended", &xpc::boolean(suspended))],
                    )?;
                    self.workspace
                        .as_mut()
                        .unwrap()
                        .clients
                        .get_mut(&destination)
                        .unwrap()
                        .suspended = suspended;
                }
                Ok(())
            }
            4 => {
                client.locked = match field(&fields, b"locked") {
                    value if value == xpc::boolean(true) => true,
                    value if value == xpc::boolean(false) => false,
                    _ => return Err(SEND_INVALID_DATA),
                };
                Ok(())
            }
            7 if fields.len() == 3 => {
                for key in [b"bundleIdentifier".as_slice(), b"uniqueID", b"name"] {
                    xpc::text(field(&fields, key))?;
                }
                Ok(())
            }
            8 if fields.len() == 1 => xpc::text(field(&fields, b"uniqueID")).map(|_| ()),
            // Without a right SpringBoard has no alert application, as after it dismisses a local
            // alert such as Low Battery. libxpc stops SpringBoard if this send fails (#64).
            5 if fields.is_empty() => Ok(()),
            _ => Err(SEND_INVALID_DATA),
        }
    }

    fn workspace_activate(&mut self, channel: u32, fields: &Fields<'_>) -> Result<(), u32> {
        let token = field(fields, b"activationToken");
        if !object(token, b"BKSWorkspaceActivationToken")?.contains_key(&b"timestamp"[..]) {
            return Err(SEND_INVALID_DATA);
        }
        let activation = optional_object(
            field(fields, b"activationSettings"),
            b"BKSApplicationActivationSettings",
        )?;
        let deactivation = optional_object(
            field(fields, b"deactivationSettings"),
            b"BKSApplicationDeactivationSettings",
        )?;
        let target = field(fields, b"bundleIdentifier");
        if target == NULL {
            return self.workspace_request_home(channel, token, activation, deactivation.is_some());
        }
        let identifier = xpc::text(target)?;
        let bundle = std::str::from_utf8(identifier).map_err(|_| SEND_INVALID_DATA)?;
        let launch = Launch {
            channel,
            bundle: bundle.to_owned(),
            token: token.to_vec(),
        };
        let workspace = self.workspace.as_mut().unwrap();
        let client = &workspace.clients[&channel];
        if client.locked
            || client.suspended
            || workspace.pending.is_some()
            || workspace.foreground.is_some()
            || field(&activation.ok_or(SEND_INVALID_DATA)?, b"suspended") == xpc::boolean(true)
        {
            return self.workspace_failed(launch);
        }
        workspace.pending = Some(launch);
        Ok(())
    }

    /// `BKSTerminateApplicationForReasonAndReportWithDescription`, which SpringBoard calls when an
    /// app is closed in the multitasking bar. Only the suspended app can be asked for here: the
    /// bar leaves out the one in front, and others have already exited.
    fn workspace_terminate(&mut self, bundle: &str) -> Result<(), u32> {
        let workspace = self.workspace.as_ref().unwrap();
        let Some(channel) = workspace.retired.as_ref()
            .filter(|(_, retired)| retired == bundle)
            .map(|(channel, _)| *channel)
        else {
            return Ok(());
        };
        // A failed send would stop SpringBoard. With its queue full, the exit is reported when
        // the next application opens, as after the host released the suspended one.
        if self.workspace_receiver(channel, 1).is_ok() {
            self.workspace_report_exit(channel, &xpc::string(bundle.as_bytes()), 0, false)?;
            self.workspace.as_mut().unwrap().retired = None;
        }
        self.workspace.as_mut().unwrap().terminated = Some(bundle.to_owned());
        Ok(())
    }

    /// The application SpringBoard ended since the last call, if any.
    pub(crate) fn workspace_termination(&mut self) -> Option<String> {
        self.workspace.as_mut()?.terminated.take()
    }

    pub(crate) fn workspace_launch_requested(&mut self) -> Option<Launch> {
        self.workspace.as_mut()?.pending.take()
    }

    /// Takes a pending launch of the application that SpringBoard suspended last.
    pub(crate) fn workspace_resume_requested(&mut self, bundle: &str) -> Option<Launch> {
        let workspace = self.workspace.as_mut()?;
        let resumes = workspace.pending.as_ref().is_some_and(|launch| {
            launch.bundle == bundle
                && workspace.retired.as_ref()
                    .is_some_and(|(channel, retired)| *channel == launch.channel && retired == bundle)
        });
        resumes.then(|| workspace.pending.take()).flatten()
    }

    pub(crate) fn workspace_launch_pending(&self) -> bool {
        self.workspace.as_ref().is_some_and(|workspace| workspace.pending.is_some())
    }

    pub(crate) fn workspace_application_active(&self) -> bool {
        self.workspace
            .as_ref()
            .is_some_and(|workspace| workspace.foreground.is_some())
    }

    fn workspace_request_home(
        &mut self,
        channel: u32,
        token: &[u8],
        activation: Option<Fields<'_>>,
        deactivated: bool,
    ) -> Result<(), u32> {
        let workspace = self.workspace.as_ref().unwrap();
        if workspace
            .handoffs
            .values()
            .any(|handoff| handoff.channel == channel)
        {
            return Ok(());
        }
        let will_resume = workspace.clients[&channel].suspended
            && activation.is_none_or(|settings| {
                field(&settings, b"suspendedEventsOnly") != xpc::boolean(true)
            });
        self.workspace_receiver(
            channel,
            1 + if will_resume {
                1 + usize::from(deactivated)
            } else {
                0
            },
        )?;
        if will_resume {
            let response = xpc::dictionary(&[
                (b"willResume", &xpc::boolean(true)),
                (b"launchFailed", &xpc::boolean(false)),
                (
                    b"encodedObjectClassName",
                    &xpc::string(b"BKSWorkspaceActivationResponse"),
                ),
            ]);
            self.workspace_emit(
                channel,
                27,
                &[
                    (b"activationResponse", &response),
                    (b"activationToken", token),
                ],
            )?;
        }
        if deactivated {
            return self.workspace_finish_home(channel, will_resume);
        }
        let receiver = self.workspace_receiver(channel, 1)?;
        let reply_port = self.allocate_receive().ok_or(SEND_TIMED_OUT)?;
        let Some(alias) = self.allocate_name() else {
            self.destroy_port(reply_port, false);
            return Err(SEND_TIMED_OUT);
        };
        self.send_once.insert(alias, reply_port);
        let operation = xpc::integer(17);
        let mut fields: Vec<(&[u8], &[u8])> =
            vec![(b"message", &operation), (b"activationToken", token)];
        let front = self
            .workspace
            .as_ref()
            .unwrap()
            .foreground
            .as_ref()
            .map(|(_, bundle)| xpc::string(bundle.as_bytes()));
        if let Some(encoded_bundle) = &front {
            fields.push((b"from", encoded_bundle));
        }
        let mut packet = xpc::packet(receiver, xpc::MESSAGE, 17, false, &xpc::message(&fields));
        packet[..4].copy_from_slice(&0x1112u32.to_le_bytes());
        packet[8..12].copy_from_slice(&alias.to_le_bytes());
        self.enqueue_guest(receiver, packet);
        self.workspace.as_mut().unwrap().handoffs.insert(
            alias,
            Handoff {
                channel,
                reply_port,
                will_resume,
            },
        );
        Ok(())
    }

    fn workspace_received_handoff(&mut self, alias: u32, data: &[u8]) -> Result<(), u32> {
        let fields = xpc::Dictionary::from_message(data)?.fields();
        if fields.keys().any(|&key| key != b"deactivationSettings") {
            return Err(SEND_INVALID_DATA);
        }
        optional_object(
            field(&fields, b"deactivationSettings"),
            b"BKSApplicationDeactivationSettings",
        )?;
        let handoff = self
            .workspace
            .as_mut()
            .unwrap()
            .handoffs
            .remove(&alias)
            .unwrap();
        self.send_once.remove(&alias);
        self.destroy_port(handoff.reply_port, false);
        self.workspace_finish_home(handoff.channel, handoff.will_resume)
    }

    fn workspace_finish_home(&mut self, channel: u32, will_resume: bool) -> Result<(), u32> {
        self.workspace_receiver(channel, 1 + usize::from(will_resume))?;
        let resume = xpc::boolean(will_resume);
        let mut fields: Vec<(&[u8], &[u8])> = vec![(b"willResume", &resume)];
        let bundle = self
            .workspace
            .as_ref()
            .unwrap()
            .foreground
            .as_ref()
            .map(|(_, name)| xpc::string(name.as_bytes()));
        if let Some(bundle) = &bundle {
            fields.push((b"from", bundle));
        }
        self.workspace_emit(channel, 18, &fields)?;
        let workspace = self.workspace.as_mut().unwrap();
        if workspace.foreground.is_some() {
            // SpringBoard finishes its zoom animation before hearing that the former application exited.
            workspace.retired = workspace.foreground.take();
        }
        if will_resume {
            self.workspace_emit(channel, 26, &[(b"suspended", &xpc::boolean(false))])?;
            self.workspace
                .as_mut()
                .unwrap()
                .clients
                .get_mut(&channel)
                .unwrap()
                .suspended = false;
        }
        Ok(())
    }

    pub(crate) fn workspace_failed(&mut self, launch: Launch) -> Result<(), u32> {
        let response = xpc::dictionary(&[
            (b"willResume", &xpc::boolean(false)),
            (b"launchFailed", &xpc::boolean(true)),
            (
                b"encodedObjectClassName",
                &xpc::string(b"BKSWorkspaceActivationResponse"),
            ),
            (b"bundleID", &xpc::string(launch.bundle.as_bytes())),
        ]);
        self.workspace_emit(
            launch.channel,
            27,
            &[
                (b"activationResponse", &response),
                (b"activationToken", &launch.token),
            ],
        )
    }

    pub(crate) fn workspace_ready(&mut self, launch: Launch, pid: u32) -> Result<(), u32> {
        self.workspace_receiver(launch.channel, 3)?;
        if let Some((channel, retired)) = self.workspace.as_ref().unwrap().retired.as_ref() {
            let channel = *channel;
            self.workspace_receiver(channel, 1 + if channel == launch.channel { 3 } else { 0 })?;
            let retired = xpc::string(retired.as_bytes());
            self.workspace_report_exit(channel, &retired, 0, false)?;
            self.workspace.as_mut().unwrap().retired = None;
        }
        let bundle = xpc::string(launch.bundle.as_bytes());
        let info = xpc::dictionary(&[
            (b"bundleId", &bundle),
            (b"pid", &xpc::integer(i64::from(pid))),
            (b"suspended", &xpc::boolean(false)),
            (b"classic", &xpc::boolean(false)),
        ]);
        self.workspace_emit(launch.channel, 21, &[(b"processInfo", &info)])?;
        self.workspace_emit(
            launch.channel,
            22,
            &[(b"bundleIdentifier", &bundle), (b"processInfo", &info)],
        )?;
        self.workspace_emit(
            launch.channel,
            18,
            &[(b"to", &bundle), (b"willResume", &xpc::boolean(false))],
        )?;
        self.workspace.as_mut().unwrap().foreground = Some((launch.channel, launch.bundle));
        Ok(())
    }

    /// SpringBoard never heard that a suspended application ended, so it only comes to the front.
    pub(crate) fn workspace_resumed(&mut self, launch: Launch) -> Result<(), u32> {
        let bundle = xpc::string(launch.bundle.as_bytes());
        self.workspace_emit(
            launch.channel,
            18,
            &[(b"to", &bundle), (b"willResume", &xpc::boolean(false))],
        )?;
        let workspace = self.workspace.as_mut().unwrap();
        workspace.retired = None;
        workspace.foreground = Some((launch.channel, launch.bundle));
        Ok(())
    }

    pub(crate) fn workspace_closed(&mut self, status: i64) -> Result<(), u32> {
        let Some((channel, bundle)) = self
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.foreground.as_ref())
        else {
            return Ok(());
        };
        let channel = *channel;
        self.workspace_receiver(channel, 2)?;
        let bundle = xpc::string(bundle.as_bytes());
        self.workspace_emit(
            channel,
            18,
            &[(b"from", &bundle), (b"willResume", &xpc::boolean(false))],
        )?;
        self.workspace_report_exit(channel, &bundle, status, true)?;
        self.workspace.as_mut().unwrap().foreground = None;
        Ok(())
    }

    fn workspace_report_exit(
        &mut self,
        channel: u32,
        bundle: &[u8],
        status: i64,
        was_receiver: bool,
    ) -> Result<(), u32> {
        let exit_info = xpc::dictionary(&[
            (b"status", &xpc::integer(status)),
            (b"wasReceiver", &xpc::boolean(was_receiver)),
            (b"terminationReason", &xpc::integer(0)),
        ]);
        self.workspace_emit(
            channel,
            23,
            &[(b"bundleIdentifier", bundle), (b"exitInfo", &exit_info)],
        )
    }

    fn workspace_receiver(&self, channel: u32, messages: usize) -> Result<u32, u32> {
        let client = self
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.clients.get(&channel))
            .ok_or(SEND_INVALID_DEST)?;
        let receiver = self
            .replies
            .get(&client.receiver)
            .ok_or(SEND_INVALID_DEST)?;
        if receiver.messages.len() + messages > receiver.queue_limit {
            return Err(SEND_TIMED_OUT);
        }
        Ok(client.receiver)
    }

    fn workspace_emit(
        &mut self,
        channel: u32,
        operation: i64,
        fields: &[(&[u8], &[u8])],
    ) -> Result<(), u32> {
        let receiver = self.workspace_receiver(channel, 1)?;
        let message = xpc::integer(operation);
        let mut fields = fields.to_vec();
        fields.push((b"message", &message));
        let response = xpc::message(&fields);
        self.enqueue_guest(
            receiver,
            xpc::packet(receiver, xpc::MESSAGE, 17, false, &response),
        );
        Ok(())
    }
}

type Fields<'a> = BTreeMap<&'a [u8], &'a [u8]>;

/// The bundle of `-[BKSSystemServicesServer client:terminateApplication:forReason:andReport:
/// withDescription:]`, sent as an XPC invocation with the client proxy as its first argument.
/// The other request of the service ends a group of applications; it is not used to close one,
/// and nothing here ends for it.
fn terminated_application(data: &[u8]) -> Result<Option<String>, u32> {
    let fields = xpc::Dictionary::from_message(data)?.fields();
    if fields.len() != 2 {
        return Err(SEND_INVALID_DATA);
    }
    match xpc::text(field(&fields, b"XPCMessageSelectorNameKey"))? {
        b"client:terminateApplication:forReason:andReport:withDescription:" => (),
        b"client:terminateApplicationGroup:forReason:andReport:withDescription:" => return Ok(None),
        _ => return Err(SEND_INVALID_DATA),
    }
    let arguments = xpc::items(field(&fields, b"XPCMessageArgumentsKey"))?;
    let [_, bundle, _, _, _] = arguments.as_slice() else {
        return Err(SEND_INVALID_DATA);
    };
    let argument = xpc::Dictionary::from_cell(bundle)?.fields();
    if field(&argument, b"XPCArgumentTypeKey") != xpc::string(b"@") {
        return Err(SEND_INVALID_DATA);
    }
    // NSXPCCoder puts an encoded object in an array of one.
    let [string] = xpc::items(field(&argument, b"XPCArgumentValueKey"))?[..] else {
        return Err(SEND_INVALID_DATA);
    };
    let string = xpc::Dictionary::from_cell(string)?.fields();
    let bytes = field(&string, b"NS.bytes");
    if field(&string, b"__XPCCoderClassKey") != xpc::string(b"NSString")
        || bytes.len() < 8
        || word(bytes, 0) != xpc::DATA
    {
        return Err(SEND_INVALID_DATA);
    }
    let bundle = bytes[8..].get(..word(bytes, 4) as usize).ok_or(SEND_INVALID_DATA)?;
    String::from_utf8(bundle.to_vec()).map(Some).map_err(|_| SEND_INVALID_DATA)
}

fn field<'a>(fields: &Fields<'a>, key: &[u8]) -> &'a [u8] {
    fields.get(key).copied().unwrap_or(&NULL)
}

fn object<'a>(data: &'a [u8], class: &[u8]) -> Result<Fields<'a>, u32> {
    let fields = xpc::Dictionary::from_cell(data)?.fields();
    if field(&fields, b"encodedObjectClassName") != xpc::string(class) {
        return Err(SEND_INVALID_DATA);
    }
    Ok(fields)
}

fn optional_object<'a>(data: &'a [u8], class: &[u8]) -> Result<Option<Fields<'a>>, u32> {
    if data == NULL {
        Ok(None)
    } else {
        object(data, class).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argument(kind: &[u8], value: &[u8]) -> Vec<u8> {
        xpc::dictionary(&[(b"XPCArgumentValueKey", value), (b"XPCArgumentTypeKey", &xpc::string(kind))])
    }

    fn ns_string(text: &[u8]) -> Vec<u8> {
        let value = xpc::dictionary(&[
            (b"__XPCCoderClassKey", &xpc::string(b"NSString")),
            (b"NS.bytes", &xpc::data(text)),
        ]);
        argument(b"@", &xpc::array(&[&value]))
    }

    /// What SpringBoard sends when Settings is closed in the multitasking bar.
    fn termination(selector: &[u8], bundle: &[u8]) -> Vec<u8> {
        let arguments = [
            argument(b"@", &xpc::string(b"xpc_value_self_proxy")),
            ns_string(bundle),
            argument(b"i", &xpc::integer(1)),
            argument(b"c", &xpc::integer(0)),
            ns_string(b"killed from app switcher"),
        ];
        let arguments: Vec<&[u8]> = arguments.iter().map(Vec::as_slice).collect();
        xpc::message(&[
            (b"XPCMessageSelectorNameKey", &xpc::string(selector)),
            (b"XPCMessageArgumentsKey", &xpc::array(&arguments)),
        ])
    }

    const TERMINATE: &[u8] = b"client:terminateApplication:forReason:andReport:withDescription:";

    #[test]
    fn reads_the_application_springboard_terminates() {
        assert_eq!(
            terminated_application(&termination(TERMINATE, b"com.apple.Preferences")),
            Ok(Some("com.apple.Preferences".to_owned()))
        );
        let group = b"client:terminateApplicationGroup:forReason:andReport:withDescription:";
        assert_eq!(terminated_application(&termination(group, b"x")), Ok(None));
        assert_eq!(terminated_application(&termination(b"client:open:", b"x")), Err(SEND_INVALID_DATA));
    }

    #[test]
    fn a_terminated_suspended_application_exits_and_does_not_resume() {
        let mut mach = Mach::new(true);
        mach.install_workspace().unwrap();
        let channel = mach.allocate_receive().unwrap();
        let receiver = mach.allocate_receive().unwrap();
        let workspace = mach.workspace.as_mut().unwrap();
        workspace.clients.insert(channel, Client { receiver, registered: true, ..Client::default() });
        workspace.retired = Some((channel, "com.apple.Preferences".to_owned()));
        // Another bundle, such as one that already exited, changes nothing.
        mach.workspace_terminate("com.apple.mobilenotes").unwrap();
        assert!(mach.replies[&receiver].messages.is_empty());
        assert_eq!(mach.workspace_termination(), None);
        mach.workspace_terminate("com.apple.Preferences").unwrap();
        // SpringBoard hears that it exited, and the host that it can let the process go.
        assert_eq!(mach.replies[&receiver].messages.len(), 1);
        assert_eq!(mach.workspace_termination().as_deref(), Some("com.apple.Preferences"));
        assert_eq!(mach.workspace_termination(), None);
        mach.workspace.as_mut().unwrap().pending =
            Some(Launch { channel, bundle: "com.apple.Preferences".to_owned(), token: Vec::new() });
        assert!(mach.workspace_resume_requested("com.apple.Preferences").is_none());
        assert!(mach.workspace_launch_pending());
    }

    #[test]
    fn only_the_application_suspended_last_resumes() {
        let mut mach = Mach::new(true);
        mach.install_workspace().unwrap();
        let channel = mach.allocate_receive().unwrap();
        let receiver = mach.allocate_receive().unwrap();
        let launch = |bundle: &str| Launch { channel, bundle: bundle.to_owned(), token: Vec::new() };
        let workspace = mach.workspace.as_mut().unwrap();
        workspace.clients.insert(channel, Client { receiver, registered: true, ..Client::default() });
        workspace.pending = Some(launch("com.apple.Preferences"));
        assert!(mach.workspace_resume_requested("com.apple.Preferences").is_none());
        mach.workspace.as_mut().unwrap().retired = Some((channel, "com.apple.Preferences".to_owned()));
        assert!(mach.workspace_resume_requested("com.apple.mobilenotes").is_none());
        assert!(mach.workspace_launch_pending());
        let resumed = mach.workspace_resume_requested("com.apple.Preferences").unwrap();
        assert!(!mach.workspace_launch_pending());
        mach.workspace_resumed(resumed).unwrap();
        // One activation message, and no exit for the next launch to report.
        assert_eq!(mach.replies[&receiver].messages.len(), 1);
        assert!(mach.workspace_application_active());
        assert!(mach.workspace.as_ref().unwrap().retired.is_none());
    }

    #[test]
    fn workspace_accepts_an_empty_local_alert_port() {
        let mut mach = Mach::new(true);
        mach.install_workspace().unwrap();
        let channel = mach.allocate_receive().unwrap();
        let receiver = mach.allocate_receive().unwrap();
        mach.issue_send(channel);
        mach.workspace.as_mut().unwrap().clients.insert(
            channel,
            Client {
                receiver,
                registered: true,
                ..Client::default()
            },
        );
        let send_right = xpc::dictionary(&[
            (b"BKSMachSendRight_port", &xpc::MACH_SEND_RIGHT.to_le_bytes()),
            (b"encodedObjectClassName", &xpc::string(b"BKSMachSendRight")),
        ]);
        let body = xpc::message(&[(b"message", &xpc::integer(5)), (b"sendRight", &send_right)]);
        let mut data = vec![1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 0];
        data.extend(body);
        let mut packet = xpc::packet(0, xpc::MESSAGE, 0, true, &data);
        packet[..4].copy_from_slice(&0x80000013u32.to_le_bytes());
        packet[8..12].copy_from_slice(&channel.to_le_bytes());
        assert_eq!(mach.workspace_message(channel, &packet), Ok(()));

        // A live right transfer needs an actual owner and cannot use this compatibility path.
        packet[HEADER_SIZE + 4..HEADER_SIZE + 8].copy_from_slice(&receiver.to_le_bytes());
        assert_eq!(mach.workspace_message(channel, &packet), Err(SEND_INVALID_DATA));

        // Dismissing the Low Battery alert leaves no alert application: no right at all (#64).
        let body = xpc::message(&[(b"message", &xpc::integer(5))]);
        let mut packet = xpc::packet(0, xpc::MESSAGE, 0, false, &body);
        packet[..4].copy_from_slice(&0x13u32.to_le_bytes());
        packet[8..12].copy_from_slice(&channel.to_le_bytes());
        assert_eq!(mach.workspace_message(channel, &packet), Ok(()));
        // Nothing is sent back for it.
        assert!(mach.replies[&receiver].messages.is_empty());
    }
}
