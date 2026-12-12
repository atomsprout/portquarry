use super::{
    allocate_plist, append_ool, Mach, HEADER_SIZE, NDR, SEND_INVALID_DATA, SEND_INVALID_DEST,
    SEND_TIMED_OUT,
};
use crate::{macho::word, vm::Vm};
use plist::{Dictionary, Value};
use pqcpu::mem::Memory;
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use std::io::Cursor;
use std::time::{SystemTime, UNIX_EPOCH};
use webpki::{anchor_from_trusted_cert, EndEntityCert, KeyUsage, ALL_VERIFICATION_ALGS};

const MAX_REQUEST: u32 = 256 * 1024;
const MAX_CERTIFICATES: usize = 32;
const ERR_SEC_PARAM: i32 = -50;
const ERR_SEC_UNIMPLEMENTED: i32 = -4;
const ERR_SEC_NOT_AVAILABLE: i32 = -25291;
const SSL_CHECKS: &[&str] = &[
    "BasicContraints",
    "BlackListedLeaf",
    "CriticalExtensions",
    "IdLinkage",
    "NonEmptySubject",
    "QualifiedCertStatements",
    "ValidIntermediates",
    "ValidLeaf",
    "ValidRoot",
];
const SSL_SERVER_EKU: &[&[u8]] = &[
    b"",
    b"U\x1d%\x00",
    b"+\x06\x01\x05\x05\x07\x03\x01",
    b"+\x06\x01\x04\x01\x827\n\x03\x03",
    b"`\x86H\x01\x86\xf8B\x04\x01",
];

impl Mach {
    pub(crate) fn install_trust(&mut self) -> Option<()> {
        let port = self.allocate_name()?;
        self.services.insert(b"com.apple.securityd".to_vec(), port);
        self.trust_port = Some(port);
        Some(())
    }

    pub(super) fn trust_message(
        &mut self,
        destination: u32,
        request: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        if word(request, 0) != 0x80000013 || word(request, 12) != 0 || word(request, 20) != 1000 {
            return Err(SEND_INVALID_DATA);
        }
        let body = &request[HEADER_SIZE..];
        if body.len() != 48
            || word(body, 0) != 2
            || body[14..16] != [21, 0]
            || body[24] > 1
            || body[25] > 1
            || body[27] != 1
            || body[28..36] != NDR
        {
            return Err(SEND_INVALID_DATA);
        }
        let reply_port = word(body, 4);
        let queue = self.replies.get(&reply_port).ok_or(SEND_INVALID_DATA)?;
        if queue.messages.len() >= queue.queue_limit {
            return Err(SEND_TIMED_OUT);
        }
        let pointer = word(body, 16);
        let length = word(body, 20);
        if length != word(body, 44) || length > MAX_REQUEST {
            return Err(SEND_INVALID_DATA);
        }
        let mut data = vec![0; length as usize];
        if length > 0 {
            if !memory.read_raw(pointer, &mut data) {
                return Err(SEND_INVALID_DATA);
            }
            if body[24] == 1 {
                vm.mach_deallocate(memory, u64::from(pointer), u64::from(length));
            }
        }
        let verdict = match word(body, 40) {
            operation @ 0..=3 => self.keychain.request(operation, &data),
            8 => evaluate(&data).map(Some),
            _ => Err(ERR_SEC_UNIMPLEMENTED),
        };
        let (address, length, status) = match verdict {
            Ok(Some(value)) => match allocate_plist(value, memory, vm) {
                Ok((address, length)) => (address, length, 0),
                Err(_) => (0, 0, ERR_SEC_NOT_AVAILABLE),
            },
            Ok(None) => (0, 0, 0),
            Err(error) => (0, 0, error),
        };
        let mut reply: Vec<_> = [0x80001200u32, 60, 0, reply_port, 0, 1001, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        append_ool(&mut reply, address, length);
        reply.extend(NDR);
        reply.extend(word(body, 36).to_le_bytes());
        reply.extend(status.to_le_bytes());
        reply.extend(length.to_le_bytes());
        self.enqueue(reply_port, reply);
        Ok(())
    }
}

fn certificates(values: &Value) -> Option<Vec<CertificateDer<'_>>> {
    let values = values.as_array()?;
    if values.len() > MAX_CERTIFICATES {
        return None;
    }
    values
        .iter()
        .map(|value| {
            let der = value.as_data()?;
            (1..=32 * 1024)
                .contains(&der.len())
                .then(|| CertificateDer::from(der))
        })
        .collect()
}

fn evaluate(data: &[u8]) -> Result<Value, i32> {
    if !data.starts_with(b"bplist00") {
        return Err(ERR_SEC_PARAM);
    }
    let input = Value::from_reader(Cursor::new(data)).map_err(|_| ERR_SEC_PARAM)?;
    let input = input.as_dictionary().ok_or(ERR_SEC_PARAM)?;
    let peers = input
        .get("certificates")
        .and_then(certificates)
        .ok_or(ERR_SEC_PARAM)?;
    let (leaf, intermediates) = peers.split_first().ok_or(ERR_SEC_PARAM)?;
    let custom = input
        .get("anchors")
        .map_or(Some(Vec::new()), certificates)
        .ok_or(ERR_SEC_PARAM)?;
    let anchors_only = input
        .get("anchorsOnly")
        .map_or(Some(false), Value::as_boolean)
        .ok_or(ERR_SEC_PARAM)?;
    let date: SystemTime = input
        .get("verifyDate")
        .and_then(Value::as_date)
        .ok_or(ERR_SEC_PARAM)?
        .into();
    let date =
        UnixTime::since_unix_epoch(date.duration_since(UNIX_EPOCH).map_err(|_| ERR_SEC_PARAM)?);
    let host = ServerName::try_from(ssl_host(input)?).map_err(|_| ERR_SEC_PARAM)?;

    let mut anchors = Vec::new();
    if !anchors_only {
        anchors.extend_from_slice(webpki_roots::TLS_SERVER_ROOTS);
    }
    anchors.extend(
        custom
            .iter()
            .filter_map(|cert| anchor_from_trusted_cert(cert).ok()),
    );
    // TLS remains in the guest. This service verifies its peer's chain, time, usage and name.
    let verified = EndEntityCert::try_from(leaf).ok().and_then(|cert| {
        cert.verify_is_valid_for_subject_name(&host).ok()?;
        let path = cert
            .verify_for_usage(
                ALL_VERIFICATION_ALGS,
                &anchors,
                intermediates,
                date,
                KeyUsage::server_auth(),
                None,
                None,
            )
            .ok()?;
        Some(
            std::iter::once(Value::Data(leaf.as_ref().to_vec()))
                .chain(
                    path.intermediate_certificates()
                        .map(|entry| Value::Data(entry.der().as_ref().to_vec())),
                )
                .collect::<Vec<_>>(),
        )
    });
    let result = if verified.is_some() { 4i32 } else { 6i32 };
    let chain =
        verified.unwrap_or_else(|| peers.iter().map(|der| Value::Data(der.to_vec())).collect());
    let details = chain
        .iter()
        .map(|_| Value::Dictionary(Dictionary::new()))
        .collect();
    Ok(Value::Dictionary(Dictionary::from_iter([
        ("chain", Value::Array(chain)),
        ("details", Value::Array(details)),
        ("info", Value::Dictionary(Dictionary::new())),
        ("result", Value::Integer(result.into())),
    ])))
}

fn ssl_host(input: &Dictionary) -> Result<&str, i32> {
    let Some([policy]) = input
        .get("policies")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return Err(ERR_SEC_UNIMPLEMENTED);
    };
    let Some([name, checks]) = policy.as_array().map(Vec::as_slice) else {
        return Err(ERR_SEC_UNIMPLEMENTED);
    };
    let checks = checks.as_dictionary().ok_or(ERR_SEC_UNIMPLEMENTED)?;
    let usages = checks
        .get("ExtendedKeyUsage")
        .and_then(Value::as_array)
        .ok_or(ERR_SEC_UNIMPLEMENTED)?;
    if name.as_string() != Some("sslServer")
        || checks.len() != SSL_CHECKS.len() + 2
        || SSL_CHECKS
            .iter()
            .any(|key| checks.get(key).and_then(Value::as_boolean) != Some(true))
        || usages.len() != SSL_SERVER_EKU.len()
        || SSL_SERVER_EKU
            .iter()
            .any(|oid| !usages.iter().any(|value| value.as_data() == Some(*oid)))
    {
        return Err(ERR_SEC_UNIMPLEMENTED);
    }
    checks
        .get("SSLHostname")
        .and_then(Value::as_string)
        .ok_or(ERR_SEC_PARAM)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const LEAF: &[u8] = include_bytes!("../../tests/fixtures/trust-leaf.der");
    const ROOT: &[u8] = include_bytes!("../../tests/fixtures/trust-root.der");

    #[test]
    fn verifies_server_name_validity_and_trusted_issuer() {
        let valid_time = 1_796_153_600; // 2026-12-01, within the test certificate's validity.
        for (host, seconds, trusted, expected) in [
            ("portquarry.test", valid_time, true, 4),
            ("another.test", valid_time, true, 6),
            ("portquarry.test", valid_time, false, 6),
            ("portquarry.test", valid_time + 10 * 86400, true, 6),
        ] {
            let mut checks =
                Dictionary::from_iter(SSL_CHECKS.iter().map(|&key| (key, Value::Boolean(true))));
            checks.insert("SSLHostname".into(), Value::String(host.into()));
            checks.insert(
                "ExtendedKeyUsage".into(),
                Value::Array(
                    SSL_SERVER_EKU
                        .iter()
                        .map(|oid| Value::Data(oid.to_vec()))
                        .collect(),
                ),
            );
            let anchors = if trusted {
                vec![Value::Data(ROOT.to_vec())]
            } else {
                vec![]
            };
            let request = Value::Dictionary(Dictionary::from_iter([
                (
                    "certificates",
                    Value::Array(vec![Value::Data(LEAF.to_vec()), Value::Data(ROOT.to_vec())]),
                ),
                ("anchors", Value::Array(anchors)),
                ("anchorsOnly", Value::Boolean(true)),
                (
                    "verifyDate",
                    Value::Date((UNIX_EPOCH + Duration::from_secs(seconds)).into()),
                ),
                (
                    "policies",
                    Value::Array(vec![Value::Array(vec![
                        Value::String("sslServer".into()),
                        Value::Dictionary(checks),
                    ])]),
                ),
            ]));
            let mut encoded = Vec::new();
            request.to_writer_binary(&mut encoded).unwrap();
            let result = evaluate(&encoded).unwrap();
            assert_eq!(
                result.as_dictionary().unwrap()["result"].as_signed_integer(),
                Some(expected),
                "{host}, trusted={trusted}, time={seconds}",
            );
        }
    }
}
