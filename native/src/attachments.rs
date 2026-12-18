// SPDX-License-Identifier: AGPL-3.0-only
//! Signal Desktop attachment format, CDN transport and size-limited decoding.
use crate::provisioning::proto;
use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use hmac::{Hmac, KeyInit, Mac};
use http::{HeaderMap, Method, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited};
use libsignal_net::{
    certs::SIGNAL_ROOT_CERTIFICATES,
    infra::{Alpn, host::Host, route::{Connector, TlsRouteFragment}, tcp_ssl::StatelessTls},
};
use libsignal_net_chat::api::UploadForm;
use rand::Rng;
use sha2::{Digest, Sha256};
use std::time::Duration;
use url::Url;

pub const MAX_MEDIA: usize = 16 * 1024 * 1024;
const MAX_CIPHERTEXT: usize = MAX_MEDIA + MAX_MEDIA / 10 + 64;
type Hmac256 = Hmac<Sha256>;

pub fn kind(content_type: &str) -> Option<&'static str> {
    match content_type {
        "image/jpeg" | "image/png" | "image/gif" | "image/webp" => Some("Photo"),
        "video/mp4" | "video/webm" | "video/quicktime" => Some("Video"),
        "audio/mpeg" | "audio/mp3" | "audio/aac" | "audio/mp4" | "audio/ogg" | "audio/webm" | "audio/wav" | "audio/x-wav" => Some("Audio"),
        _ => None,
    }
}

pub fn encrypt(plaintext: &[u8]) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), &'static str> {
    if plaintext.is_empty() || plaintext.len() > MAX_MEDIA {
        return Err("Attachment is empty or too large");
    }
    let mut rng = rand::rng();
    let mut keys = vec![0u8; 64];
    let mut iv = [0u8; 16];
    rng.fill(keys.as_mut_slice());
    rng.fill(&mut iv);
    // Desktop logPadSize adds zero padding before the cipher's PKCS#7 padding.
    let padded = (1.05_f64.powf(((plaintext.len() as f64).ln() / 1.05_f64.ln()).ceil()).floor() as usize)
        .max(plaintext.len()).max(541);
    let mut buffer = vec![0; padded + 16];
    buffer[..plaintext.len()].copy_from_slice(plaintext);
    let ciphertext = cbc::Encryptor::<aes::Aes256>::new_from_slices(&keys[..32], &iv)
        .map_err(|_| "Invalid attachment key")?
        .encrypt_padded::<Pkcs7>(&mut buffer, padded)
        .map_err(|_| "Could not encrypt attachment")?;
    let mut encrypted = iv.to_vec();
    encrypted.extend_from_slice(ciphertext);
    let mut mac = Hmac256::new_from_slice(&keys[32..]).unwrap();
    mac.update(&encrypted);
    encrypted.extend_from_slice(&mac.finalize().into_bytes());
    let digest = Sha256::digest(&encrypted).to_vec();
    Ok((encrypted, keys, digest))
}

pub fn decrypt(mut encrypted: Vec<u8>, pointer: &proto::AttachmentPointer) -> Result<Vec<u8>, &'static str> {
    let keys = pointer.key.as_deref().filter(|bytes| bytes.len() == 64).ok_or("Missing attachment key")?;
    let digest = pointer.digest.as_deref().filter(|bytes| bytes.len() == 32).ok_or("Missing attachment digest")?;
    let size = pointer.size.ok_or("Missing attachment size")? as usize;
    if size == 0 || size > MAX_MEDIA || encrypted.len() < 64 || encrypted.len() > MAX_CIPHERTEXT {
        return Err("Invalid attachment size");
    }
    if Sha256::digest(&encrypted).as_slice() != digest {
        return Err("Attachment digest mismatch");
    }
    let (data, tag) = encrypted.split_at(encrypted.len() - 32);
    let mut mac = Hmac256::new_from_slice(&keys[32..]).unwrap();
    mac.update(data);
    mac.verify_slice(tag).map_err(|_| "Attachment authentication failed")?;
    let end = encrypted.len() - 32;
    let (iv, rest) = encrypted[..end].split_at_mut(16);
    let plain = cbc::Decryptor::<aes::Aes256>::new_from_slices(&keys[..32], iv)
        .map_err(|_| "Invalid attachment key")?
        .decrypt_padded::<Pkcs7>(rest)
        .map_err(|_| "Invalid attachment padding")?;
    if plain.len() < size || plain[size..].iter().any(|byte| *byte != 0) {
        return Err("Invalid attachment plaintext size");
    }
    Ok(plain[..size].to_vec())
}

async fn request(url: &Url, method: Method, headers: HeaderMap, body: Vec<u8>, maximum: usize) -> Result<(StatusCode, HeaderMap, Vec<u8>), &'static str> {
    https_request(url,method,headers,body,maximum,&["cdn.signal.org","cdn2.signal.org","cdn3.signal.org"]).await
}

pub(crate) async fn https_request(url: &Url, method: Method, headers: HeaderMap, body: Vec<u8>, maximum: usize, allowed_hosts:&[&str]) -> Result<(StatusCode, HeaderMap, Vec<u8>), &'static str> {
    let host = url.host_str().filter(|host| allowed_hosts.contains(host))
        .ok_or("Unrecognized Signal service host")?;
    if url.scheme() != "https" || url.port_or_known_default() != Some(443) || !url.username().is_empty() || url.password().is_some() {
        return Err("Invalid attachment URL");
    }
    let operation = async {
        let stream = tokio::net::TcpStream::connect((host, 443)).await.map_err(|_| "Attachment connection failed")?;
        let tls = StatelessTls.connect_over(stream, TlsRouteFragment{
            root_certs: SIGNAL_ROOT_CERTIFICATES,
            sni: Host::Domain(host.into()), alpn: Some(Alpn::Http1_1), min_protocol_version: None,
        }, "signaljibo-attachment").await.map_err(|_| "Attachment TLS failed")?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tls)).await.map_err(|_| "Attachment HTTP failed")?;
        tokio::spawn(async move { let _ = connection.await; });
        let mut path = url.path().to_owned();
        if let Some(query) = url.query() { path.push('?'); path.push_str(query); }
        let mut request = http::Request::builder().method(method).uri(path).body(Full::new(Bytes::from(body))).map_err(|_| "Invalid attachment request")?;
        *request.headers_mut() = headers;
        request.headers_mut().insert(header::HOST, host.parse().map_err(|_| "Invalid attachment host")?);
        let response = sender.send_request(request).await.map_err(|_| "Attachment HTTP request failed")?;
        let (parts, stream) = response.into_parts();
        let bytes = Limited::new(stream, maximum).collect().await.map_err(|_| "Attachment response too large")?.to_bytes();
        Ok((parts.status, parts.headers, bytes.to_vec()))
    };
    tokio::time::timeout(Duration::from_secs(90), operation).await.map_err(|_| "Attachment transfer timed out")?
}

pub async fn upload(form: UploadForm, ciphertext: Vec<u8>) -> Result<(u32,String), &'static str> {
    let url = Url::parse(&form.signed_upload_url).map_err(|_| "Invalid attachment upload URL")?;
    let mut headers = HeaderMap::new();
    for (key,value) in &form.headers {
        headers.insert(http::HeaderName::from_bytes(key.as_bytes()).map_err(|_| "Invalid upload header")?, value.parse().map_err(|_| "Invalid upload header")?);
    }
    if form.cdn == 3 {
        headers.insert("tus-resumable", "1.0.0".parse().unwrap());
        headers.insert("upload-length", ciphertext.len().to_string().parse().unwrap());
        headers.insert("upload-metadata", format!("filename {}", STANDARD.encode(&form.key)).parse().map_err(|_| "Invalid upload metadata")?);
        headers.insert(header::CONTENT_TYPE, "application/offset+octet-stream".parse().unwrap());
        let (status,_,_) = request(&url,Method::POST,headers,ciphertext,65536).await?;
        if !status.is_success() { return Err("Signal attachment upload rejected"); }
    } else if form.cdn == 2 {
        let (status,response,_) = request(&url,Method::POST,headers,Vec::new(),65536).await?;
        if !status.is_success() { return Err("Signal attachment upload rejected"); }
        let location = response.get(header::LOCATION).and_then(|v| v.to_str().ok()).ok_or("Missing upload location")?;
        let target = url.join(location).map_err(|_| "Invalid upload location")?;
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_RANGE,format!("bytes 0-*/{}",ciphertext.len()).parse().unwrap());
        let (status,_,_) = request(&target,Method::PUT,headers,ciphertext,65536).await?;
        if !status.is_success() { return Err("Attachment transfer rejected"); }
    } else { return Err("Unsupported Signal attachment CDN"); }
    Ok((form.cdn,form.key))
}

pub async fn download(pointer: &proto::AttachmentPointer) -> Result<Vec<u8>, &'static str> {
    let host = match pointer.cdn_number.unwrap_or(0) {0=>"cdn.signal.org",2=>"cdn2.signal.org",3=>"cdn3.signal.org",_=>return Err("Unsupported attachment CDN")};
    let key = match pointer.attachment_identifier.as_ref() {
        Some(proto::attachment_pointer::AttachmentIdentifier::CdnKey(key)) => key.clone(),
        Some(proto::attachment_pointer::AttachmentIdentifier::CdnId(id)) => id.to_string(),
        None => return Err("Missing attachment identifier"),
    };
    if key.is_empty() || key.len() > 256 {return Err("Invalid attachment identifier");}
    let mut url=Url::parse(&format!("https://{host}/attachments/")).unwrap();
    url.path_segments_mut().map_err(|_| "Invalid attachment URL")?.pop_if_empty().push(&key);
    let (status,_,body)=request(&url,Method::GET,HeaderMap::new(),Vec::new(),MAX_CIPHERTEXT).await?;
    if !status.is_success(){return Err("Attachment download rejected");}
    decrypt(body,pointer)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signal_attachment_cipher_checks_digest_mac_padding_and_size() {
        let original = vec![0x5a; 1203];
        let (encrypted,key,digest)=encrypt(&original).unwrap();
        let pointer=proto::AttachmentPointer{key:Some(key),digest:Some(digest),size:Some(original.len() as u32),..Default::default()};
        assert_eq!(decrypt(encrypted.clone(),&pointer).unwrap(),original);
        let mut tampered=encrypted.clone();tampered[20]^=1;
        assert!(decrypt(tampered,&pointer).is_err());
        let mut bad=pointer.clone();bad.key.as_mut().unwrap()[33]^=1;
        assert!(decrypt(encrypted.clone(),&bad).is_err());
        bad=pointer;bad.size=Some(1);
        assert!(decrypt(encrypted,&bad).is_err());
    }
}
