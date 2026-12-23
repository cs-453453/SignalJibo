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
    #[serde(default)]
    pub pending:BTreeSet<String>,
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
    let mut pending=BTreeSet::new();
    for invitation in group.members_pending_profile_key {
        if let Some(member)=invitation.member {
            let ciphertext:UuidCiphertext=zkgroup::deserialize(&member.user_id).map_err(|_|"Invalid pending member")?;
            let id=params.decrypt_service_id(ciphertext).map_err(|_|"Pending member authentication failed")?;
            pending.insert(id.service_id_string());
        }
    }
    Ok(GroupInfo{pending,master_key:STANDARD.encode(key),title,revision:group.version,members,admins,timer,announcements_only:group.announcements_only,terminated:group.terminated})
}

pub async fn fetch_visible(socket:&ChatConnection,aci:Aci,pni:Pni,key:&[u8])->Result<GroupInfo,&'static str>{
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
    if info.terminated||!(info.members.contains(&aci.service_id_string())||info.pending.contains(&aci.service_id_string())){return Err("Account is not a current group member");}
    Ok(info)
}
pub async fn fetch(socket:&ChatConnection,aci:Aci,pni:Pni,key:&[u8])->Result<GroupInfo,&'static str>{
    let info=fetch_visible(socket,aci,pni,key).await?;
    if !info.members.contains(&aci.service_id_string()){return Err("Account is not a current group member");}
    Ok(info)
}

fn server_params()->Result<ServerPublicParams,&'static str>{
    let encoded:String=serde_json::from_str(include_str!("../group-server-params.json")).map_err(|_|"Invalid group server params")?;
    zkgroup::deserialize(&STANDARD.decode(encoded).map_err(|_|"Malformed group server params")?).map_err(|_|"Invalid group server params")
}
fn random()->[u8;32]{let mut value=[0;32];rand::rng().fill(&mut value);value}
async fn own_presentation(socket:&ChatConnection,aci:Aci,key:[u8;32],params:GroupSecretParams)->Result<Vec<u8>,&'static str>{
    let server=server_params()?;
    let key=zkgroup::profiles::ProfileKey::create(key);
    let context=server.create_profile_key_credential_request_context(random(),aci,key);
    let version=String::from_utf8(key.get_profile_key_version(aci).hex_bytes().to_vec()).map_err(|_|"Invalid profile version")?;
    let path=format!("/v1/profile/{}/{}/{}?credentialType=expiringProfileKey",aci.service_id_string(),version,hex(&zkgroup::serialize(&context.get_request())));
    let response=socket.send(Request{method:http::Method::GET,path:path.parse().map_err(|_|"Invalid profile route")?,headers:http::HeaderMap::new(),body:None},Duration::from_secs(15)).await.map_err(|_|"Could not request profile credential")?;
    if !response.status.is_success(){return Err("Signal rejected profile credential request");}
    let value:Value=serde_json::from_slice(response.body.as_deref().ok_or("Missing profile credential")?).map_err(|_|"Invalid profile response")?;
    let raw=STANDARD.decode(value["credential"].as_str().ok_or("Profile credential missing")?).map_err(|_|"Malformed profile credential")?;
    let response:zkgroup::profiles::ExpiringProfileKeyCredentialResponse=zkgroup::deserialize(&raw).map_err(|_|"Invalid profile credential")?;
    let seconds=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_|"Invalid clock")?.as_secs();
    let credential=server.receive_expiring_profile_key_credential(&context,&response,Timestamp::from_epoch_seconds(seconds)).map_err(|_|"Profile credential verification failed")?;
    Ok(zkgroup::serialize(&server.create_expiring_profile_key_credential_presentation(random(),params,credential)))
}
fn title_blob(params:&GroupSecretParams,title:&str)->Result<Vec<u8>,&'static str>{
    if title.trim().is_empty()||title.chars().count()>120{return Err("Invalid group title");}
    let blob=proto::GroupAttributeBlob{content:Some(proto::group_attribute_blob::Content::Title(title.trim().into()))};
    Ok(params.encrypt_blob_with_padding(random(),&blob.encode_to_vec(),20))
}
async fn group_request(socket:&ChatConnection,aci:Aci,pni:Pni,params:&GroupSecretParams,method:http::Method,body:Vec<u8>)->Result<Vec<u8>,&'static str>{
    let mut headers=http::HeaderMap::new();
    headers.insert(http::header::AUTHORIZATION,credential(socket,aci,pni,params).await?.parse().map_err(|_|"Invalid group authorization")?);
    headers.insert(http::header::CONTENT_TYPE,"application/x-protobuf".parse().unwrap());
    let url=url::Url::parse("https://storage.signal.org/v2/groups").unwrap();
    let (status,_,body)=crate::attachments::https_request(&url,method,headers,body,4*1024*1024,&["storage.signal.org"]).await?;
    if !status.is_success(){return Err("Signal rejected group update");}Ok(body)
}
pub async fn create(socket:&ChatConnection,aci:Aci,pni:Pni,profile_key:[u8;32],title:&str)->Result<GroupInfo,&'static str>{
    let key=random();let params=GroupSecretParams::derive_from_master_key(GroupMasterKey::new(key));
    let title=title_blob(&params,title)?;
    let presentation=own_presentation(socket,aci,profile_key,params).await?;
    use proto::access_control::AccessRequired;
    let group=proto::Group{public_key:zkgroup::serialize(&params.get_public_params()),title,access_control:Some(proto::AccessControl{
        attributes:AccessRequired::Member as i32,members:AccessRequired::Member as i32,add_from_invite_link:AccessRequired::Unsatisfiable as i32,member_label:AccessRequired::Member as i32,
    }),members:vec![proto::Member{role:proto::member::Role::Administrator as i32,presentation,..Default::default()}],..Default::default()};
    group_request(socket,aci,pni,&params,http::Method::PUT,group.encode_to_vec()).await?;
    fetch(socket,aci,pni,&key).await
}

pub async fn update(socket:&ChatConnection,aci:Aci,pni:Pni,key:&[u8],action:&str,value:&str)->Result<(GroupInfo,Vec<u8>,BTreeSet<String>),&'static str>{
    let old=fetch(socket,aci,pni,key).await?;
    let own=aci.service_id_string();
    if !old.admins.contains(&own){return Err("Only group administrators can manage this group on Jibo");}
    let params=GroupSecretParams::derive_from_master_key(GroupMasterKey::new(key.try_into().map_err(|_|"Invalid group key")?));
    use proto::group_change::actions::*;
    let mut actions=proto::group_change::Actions{version:old.revision.checked_add(1).ok_or("Group revision exhausted")?,..Default::default()};
    if action=="rename"{actions.modify_title=Some(ModifyTitleAction{title:title_blob(&params,value)?});}
    else{
        let target=Aci::parse_from_service_id_string(value).ok_or("Invalid group member")?;
        if target==aci{return Err("Cannot change your own membership here");}
        let encrypted=zkgroup::serialize(&params.encrypt_service_id(target.into()));
        match action{
            "invite" if !old.members.contains(value)&&!old.pending.contains(value)=>{
                let timestamp=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_|"Invalid clock")?.as_millis() as u64;
                actions.add_members_pending_profile_key.push(AddMemberPendingProfileKeyAction{added:Some(proto::MemberPendingProfileKey{
                    member:Some(proto::Member{user_id:encrypted,role:proto::member::Role::Default as i32,..Default::default()}),added_by_user_id:zkgroup::serialize(&params.encrypt_service_id(aci.into())),timestamp
                })});
            },
            "remove" if old.members.contains(value)=>actions.delete_members.push(DeleteMemberAction{deleted_user_id:encrypted}),
            "remove" if old.pending.contains(value)=>actions.delete_members_pending_profile_key.push(DeleteMemberPendingProfileKeyAction{deleted_user_id:encrypted}),
            "admin" if old.members.contains(value)&&!old.admins.contains(value)=>actions.modify_member_roles.push(ModifyMemberRoleAction{user_id:encrypted,role:proto::member::Role::Administrator as i32}),
            "member" if old.admins.contains(value)=>actions.modify_member_roles.push(ModifyMemberRoleAction{user_id:encrypted,role:proto::member::Role::Default as i32}),
            _=>return Err("Invalid group membership change"),
        }
    }
    let response=group_request(socket,aci,pni,&params,http::Method::PATCH,actions.encode_to_vec()).await?;
    let change=proto::GroupChangeResponse::decode(response.as_slice()).map_err(|_|"Invalid group change response")?.group_change.ok_or("Missing group change")?;
    server_params()?.verify_signature(&change.actions,change.server_signature.as_slice().try_into().map_err(|_|"Invalid group change signature")?).map_err(|_|"Group change signature invalid")?;
    let updated=fetch(socket,aci,pni,key).await?;
    if updated.revision<actions.version{return Err("Group update not yet confirmed");}
    let recipients=old.members.union(&old.pending).chain(updated.members.union(&updated.pending)).cloned().collect();
    Ok((updated,change.encode_to_vec(),recipients))
}

pub async fn respond_invite(socket:&ChatConnection,aci:Aci,pni:Pni,profile_key:[u8;32],key:&[u8],accept:bool)->Result<(Option<GroupInfo>,Vec<u8>,BTreeSet<String>,u32),&'static str>{
    let old=fetch_visible(socket,aci,pni,key).await?;let own=aci.service_id_string();
    if !old.pending.contains(&own)||old.members.contains(&own){return Err("Group invitation is unavailable");}
    let params=GroupSecretParams::derive_from_master_key(GroupMasterKey::new(key.try_into().map_err(|_|"Invalid group key")?));
    use proto::group_change::actions::*;
    let version=old.revision.checked_add(1).ok_or("Group revision exhausted")?;
    let mut actions=proto::group_change::Actions{version,..Default::default()};
    if accept{actions.promote_members_pending_profile_key.push(PromoteMemberPendingProfileKeyAction{presentation:own_presentation(socket,aci,profile_key,params).await?,..Default::default()});}
    else{actions.delete_members_pending_profile_key.push(DeleteMemberPendingProfileKeyAction{deleted_user_id:zkgroup::serialize(&params.encrypt_service_id(aci.into()))});}
    let response=group_request(socket,aci,pni,&params,http::Method::PATCH,actions.encode_to_vec()).await?;
    let change=proto::GroupChangeResponse::decode(response.as_slice()).map_err(|_|"Invalid group invitation response")?.group_change.ok_or("Missing group change")?;
    server_params()?.verify_signature(&change.actions,change.server_signature.as_slice().try_into().map_err(|_|"Invalid group change signature")?).map_err(|_|"Group change signature invalid")?;
    let updated=if accept{Some(fetch(socket,aci,pni,key).await?)}else{None};
    let recipients=old.members.union(&old.pending).cloned().collect();
    Ok((updated,change.encode_to_vec(),recipients,version))
}

pub async fn call_setup(socket:&ChatConnection,aci:Aci,pni:Pni,key:&[u8])->Result<Value,&'static str>{
    let info=fetch(socket,aci,pni,key).await?;
    let params=GroupSecretParams::derive_from_master_key(GroupMasterKey::new(key.try_into().map_err(|_|"Invalid group key")?));
    let mut headers=http::HeaderMap::new();
    headers.insert(http::header::AUTHORIZATION,credential(socket,aci,pni,&params).await?.parse().map_err(|_|"Invalid group auth")?);
    let url=url::Url::parse("https://storage.signal.org/v2/groups/token").unwrap();
    let (status,_,body)=crate::attachments::https_request(&url,http::Method::GET,headers,Vec::new(),65536,&["storage.signal.org"]).await?;
    if !status.is_success(){return Err("Signal rejected group call membership proof");}
    let proof=proto::ExternalGroupCredential::decode(body.as_slice()).map_err(|_|"Invalid group call proof")?.token;
    if proof.is_empty(){return Err("Missing group call proof");}
    let members:Vec<_>=info.members.iter().filter_map(|id|Aci::parse_from_service_id_string(id)).map(|id|serde_json::json!({"user":STANDARD.encode(id.service_id_binary()),"member":STANDARD.encode(zkgroup::serialize(&params.encrypt_service_id(id.into())))})).collect();
    Ok(serde_json::json!({"id":STANDARD.encode(params.get_group_identifier()),"proof":STANDARD.encode(proof.as_bytes()),"members":members,"self":STANDARD.encode(aci.service_id_binary()),"url":"https://sfu.voip.signal.org/"}))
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
        let mut group=group;
        let invitee=Aci::parse_from_service_id_string("03030303-0303-0303-0303-030303030303").unwrap();
        group.members_pending_profile_key.push(proto::MemberPendingProfileKey{member:Some(proto::Member{user_id:zkgroup::serialize(&params.encrypt_service_id(invitee.into())),role:proto::member::Role::Default as i32,..Default::default()}),..Default::default()});
        let response=proto::GroupResponse{group:Some(group.clone()),..Default::default()};
        let info=decode_group(&key,&response.encode_to_vec()).unwrap();
        assert_eq!(info.title,"Synthetic group");
        assert_eq!(info.revision,9);
        assert!(info.members.contains(&aci.service_id_string()));
        assert!(info.admins.contains(&aci.service_id_string()));
        assert!(info.pending.contains(&invitee.service_id_string()));
        assert!(!info.members.contains(&invitee.service_id_string()));
        assert!(title_blob(&params," ").is_err());
        assert!(decode_group(&[9;32],&response.encode_to_vec()).is_err());
        let mut corrupt=group;corrupt.title[0]^=1;
        assert!(decode_group(&key,&proto::GroupResponse{group:Some(corrupt),..Default::default()}.encode_to_vec()).is_err());
    }
}
