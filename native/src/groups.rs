// SPDX-License-Identifier: AGPL-3.0-only
//! Private group metadata uses the exact Signal Desktop group schema and zkgroup
//! presentations. Only current authenticated members are exposed in a conversation.
use crate::provisioning::proto;
use base64::{Engine as _,engine::general_purpose::STANDARD};
use libsignal_net::chat::{ChatConnection,Request};
use libsignal_protocol::{Aci,Pni,ServiceId};
use prost::Message;
use rand::Rng;
use serde::{Deserialize,Serialize};
use serde_json::Value;
use std::{collections::BTreeSet,time::{Duration,SystemTime,UNIX_EPOCH}};
use zkgroup::{ServerPublicParams,Timestamp,auth::AuthCredentialWithPniResponse,groups::{GroupMasterKey,GroupSecretParams,UuidCiphertext}};

#[derive(Clone,Serialize,Deserialize)]
pub struct GroupInfo {
    pub master_key:String,
    pub title:String,
    pub revision:u32,
    pub members:BTreeSet<String>,
    pub admins:BTreeSet<String>,
    pub timer:u32,
    pub announcements_only:bool,
    pub terminated:bool,
}

pub fn identifier(key:&[u8])->Result<String,&'static str>{
    let raw:[u8;32]=key.try_into().map_err(|_|"Invalid group master key")?;
    let params=GroupSecretParams::derive_from_master_key(GroupMasterKey::new(raw));
    Ok(format!("group:{}",STANDARD.encode(params.get_group_identifier())))
}

fn hex(bytes:&[u8])->String {
    bytes.iter().map(|byte|format!("{byte:02x}")).collect()
}
async fn credential(socket:&ChatConnection,aci:Aci,pni:Pni,params:&GroupSecretParams)->Result<String,&'static str>{
    let day=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_|"Invalid robot clock")?.as_secs()/86400*86400;
    let path=format!("/v1/certificate/auth/group?redemptionStartSeconds={day}&redemptionEndSeconds={}&v101=true&zkcCredential=true",day+86400);
    let response=socket.send(Request{method:http::Method::GET,path:path.parse().map_err(|_|"Invalid group credential route")?,headers:http::HeaderMap::new(),body:None},Duration::from_secs(15))
        .await.map_err(|_|"Could not request group credential")?;
    if !response.status.is_success(){return Err("Signal group credential request rejected");}
    let value:Value=serde_json::from_slice(response.body.as_deref().ok_or("Missing group credential")?).map_err(|_|"Invalid group credential response")?;
    let response_pni=value["pni"].as_str().and_then(|pni|Pni::parse_from_service_id_string(&format!("PNI:{pni}"))).ok_or("Signal group credential PNI missing")?;
    if response_pni!=pni{return Err("Signal group credential identity changed");}
    let today=value["credentials"].as_array().and_then(|items|items.iter().find(|item|item["redemptionTime"].as_u64()==Some(day))).ok_or("Missing current group credential")?;
    let raw=STANDARD.decode(today["credential"].as_str().ok_or("Missing group credential bytes")?).map_err(|_|"Malformed group credential")?;
    let server_encoded:String=serde_json::from_str(include_str!("../group-server-params.json")).map_err(|_|"Invalid upstream group params")?;
    let server:ServerPublicParams=zkgroup::deserialize(&STANDARD.decode(server_encoded).map_err(|_|"Malformed upstream group params")?).map_err(|_|"Invalid upstream group params")?;
    let response=AuthCredentialWithPniResponse::new(&raw).map_err(|_|"Invalid group credential")?;
    let credential=response.receive(&server,aci,pni,Timestamp::from_epoch_seconds(day)).map_err(|_|"Unverified group credential")?;
    let mut randomness=[0u8;32];rand::rng().fill(&mut randomness);
    let presentation=credential.present(&server,params,randomness);
    let user=hex(&zkgroup::serialize(&params.get_public_params()));
    let password=hex(&zkgroup::serialize(&presentation));
    Ok(format!("Basic {}",STANDARD.encode(format!("{user}:{password}"))))
}

pub fn decode_group(key:&[u8],response:&[u8])->Result<GroupInfo,&'static str>{
    let raw:[u8;32]=key.try_into().map_err(|_|"Invalid group key")?;
    let params=GroupSecretParams::derive_from_master_key(GroupMasterKey::new(raw));
    let group=proto::GroupResponse::decode(response).map_err(|_|"Invalid group response")?.group.ok_or("Missing group state")?;
    if group.public_key!=zkgroup::serialize(&params.get_public_params()){return Err("Unexpected group public parameters");}
    let title=if group.title.is_empty(){"Signal group".into()}else{
        let raw=params.decrypt_blob_with_padding(&group.title).map_err(|_|"Group title authentication failed")?;
        match proto::GroupAttributeBlob::decode(raw.as_slice()).map_err(|_|"Invalid group title")?.content{
            Some(proto::group_attribute_blob::Content::Title(title))=>title.chars().take(120).collect(),
            _=>return Err("Invalid group title")
        }
    };
    let timer=if group.disappearing_messages_timer.is_empty(){0}else{
        let raw=params.decrypt_blob_with_padding(&group.disappearing_messages_timer).map_err(|_|"Invalid group timer")?;
        match proto::GroupAttributeBlob::decode(raw.as_slice()).map_err(|_|"Invalid group timer")?.content{
            Some(proto::group_attribute_blob::Content::DisappearingMessagesDuration(duration))=>duration,
            _=>return Err("Invalid group timer")
        }
    };
    let mut members=BTreeSet::new();let mut admins=BTreeSet::new();
    for member in group.members{
        let ciphertext:UuidCiphertext=zkgroup::deserialize(&member.user_id).map_err(|_|"Invalid encrypted group member")?;
        let id=params.decrypt_service_id(ciphertext).map_err(|_|"Group member authentication failed")?;
        if !matches!(id,ServiceId::Aci(_)){continue;}
        let id=id.service_id_string();
        if member.role==proto::member::Role::Administrator as i32{admins.insert(id.clone());}
        members.insert(id);
    }
    Ok(GroupInfo{master_key:STANDARD.encode(key),title,revision:group.version,members,admins,timer,announcements_only:group.announcements_only,terminated:group.terminated})
}

pub async fn fetch(socket:&ChatConnection,aci:Aci,pni:Pni,key:&[u8])->Result<GroupInfo,&'static str>{
    let raw:[u8;32]=key.try_into().map_err(|_|"Invalid group master key")?;
    let params=GroupSecretParams::derive_from_master_key(GroupMasterKey::new(raw));
    let auth=credential(socket,aci,pni,&params).await?;
    let mut headers=http::HeaderMap::new();
    headers.insert(http::header::AUTHORIZATION,auth.parse().map_err(|_|"Invalid group authorization")?);
    headers.insert(http::header::CONTENT_TYPE,"application/x-protobuf".parse().unwrap());
    let url=url::Url::parse("https://storage.signal.org/v2/groups").unwrap();
    let (status,_,body)=crate::attachments::https_request(&url,http::Method::GET,headers,Vec::new(),4*1024*1024,&["storage.signal.org"]).await?;
    if !status.is_success(){return Err("Signal group state request rejected");}
    let info=decode_group(key,&body)?;
    if info.terminated||!info.members.contains(&aci.service_id_string()){return Err("Account is not a current group member");}
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_attributes_and_members_are_authenticated() {
        let key=[7u8;32];
        let params=GroupSecretParams::derive_from_master_key(GroupMasterKey::new(key));
        let aci=Aci::parse_from_service_id_string("02020202-0202-0202-0202-020202020202").unwrap();
        let title=proto::GroupAttributeBlob{content:Some(proto::group_attribute_blob::Content::Title("Synthetic group".into()))};
        let group=proto::Group{
            public_key:zkgroup::serialize(&params.get_public_params()),
            title:params.encrypt_blob_with_padding([1;32],&title.encode_to_vec(),20),
            version:9,
            members:vec![proto::Member{user_id:zkgroup::serialize(&params.encrypt_service_id(ServiceId::from(aci))),role:proto::member::Role::Administrator as i32,..Default::default()}],
            ..Default::default()
        };
        let response=proto::GroupResponse{group:Some(group.clone()),..Default::default()};
        let info=decode_group(&key,&response.encode_to_vec()).unwrap();
        assert_eq!(info.title,"Synthetic group");
        assert_eq!(info.revision,9);
        assert!(info.members.contains(&aci.service_id_string()));
        assert!(info.admins.contains(&aci.service_id_string()));
        assert!(decode_group(&[9;32],&response.encode_to_vec()).is_err());
        let mut corrupt=group;corrupt.title[0]^=1;
        assert!(decode_group(&key,&proto::GroupResponse{group:Some(corrupt),..Default::default()}.encode_to_vec()).is_err());
    }
}
