// Synthetic metadata only. Exercise the reference formatters and error mapper offline.
import * as output from "../../src/plugins/spotify/output";
import { SpotifyClient } from "../../src/plugins/spotify/client";
const examples = [];
function capture(kind:string, offset:number, show:(mode:any)=>void) {
  function run(mode:any) {
    const log = console.log, write = process.stdout.write;
    let result = "";
    console.log = line => { result += line+"\n"; };
    process.stdout.write = (s:any) => { result += String(s); return true; };
    try { show(mode); } finally { console.log = log; process.stdout.write = write; }
    return result;
  }
  examples.push({ kind, offset, data:JSON.parse(run({json:true})), text:run({}), uris:run({urisOnly:true}) });
}
function item(type:string, fields={}) {
  return {id:"demo",name:"Démo "+type,uri:"spotify:"+type+":demo", ...fields};
}
const artists=[item("artist"),item("artist",{name:"Other"})];
const track=item("track",{artists,durationMs:120999,album:item("album")});
const episode=item("episode",{durationMs:4300200,resumePoint:{resumePositionMs:61234}});
const playlist=item("playlist",{ownerName:"Zoë",ownerId:"user",description:"A list",collaborative:true,public:false,totalItems:12,snapshotId:"s1"});
for (const [k,v,show] of [
  ["track",track,output.printTrackList],
  ["album",item("album",{artists,totalTracks:2,releaseDate:"2020-03"}),output.printAlbumList],
  ["artist",item("artist",{genres:["a","b","c","d"]}),output.printArtistList],
  ["playlist",playlist,output.printPlaylistList],
  ["episode",episode,output.printEpisodeList],
  ["chapter",item("chapter",{durationMs:1000}),output.printChapterList],
  ["show",item("show",{publisher:"Synthetic"}),output.printShowList],
  ["audiobook",item("audiobook",{authors:[{name:"Writer"}]}),output.printAudiobookList]
] as const) {
  capture(k,0,m=>output.printGet(k,v,m));
  capture(k,4,m=>show([v] as any,"Results",m,10,4));
}
capture("entry",7,m=>output.printPlaylistItems(playlist as any,[{track},{episode},{}] as any,m,12,7));
capture("saved",1,m=>output.printSavedTracks([{item:track,addedAt:"2026-01-02"}] as any,m,5,1));
capture("history",0,m=>output.printHistory([{track,playedAt:"2026-02-01"}] as any,m));
const device={id:"a",name:"Desk",type:"Computer",isActive:true,volumePercent:0};
capture("devices",0,m=>output.printDevices([device,{...device,id:null,volumePercent:null,isActive:false}] as any,m));
capture("devices",0,m=>output.printDevices([],m));
capture("account",0,m=>output.printAccount({id:"test",displayName:"User",uri:"spotify:user:test",externalUrl:"https://example.test"} as any,{authorizedAt:"2026-01-01T00:00:00Z",readOnly:true,scopes:["a","b"]} as any,m));
for(const state of [null,{item:track,isPlaying:true,progressMs:45000,device,shuffleState:true,repeatState:"off",context:playlist},{item:episode,progressMs:null,repeatState:"track"},{item:null,repeatState:"off"}]){
  capture("status",0,m=>output.printPlayerStatus(state as any,m));
}
capture("queue",0,m=>output.printQueue({currentlyPlaying:episode,queue:[track,episode]} as any,m));
capture("queue",0,m=>output.printQueue({currentlyPlaying:null,queue:[]},m));
const errors=[];
const client=new SpotifyClient({} as any);
for(const [status,path,body] of [
  [403,"/me/player","PREMIUM_REQUIRED"],[404,"/me/player","NO_ACTIVE_DEVICE"],
  [404,"/me/player","missing"],[403,"/me","User may not be registered"],
  [403,"/playlists/a","no access"],[401,"/me","expired"],[400,"/search","invalid"],[500,"/me","fail"]
] as const) {
  const raw=JSON.stringify({error:{message:body}});
  const e=(client as any).mapError(status,raw,"GET",path);
  errors.push({status,path,raw,code:e.code,message:e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")});
}
const mappings=[];
for(const kind of ["artist","album","track","playlist","show","episode","chapter","audiobook"]){
  const raw={...item(kind),type:kind,release_date:"2026",total_tracks:5,disc_number:2,
    explicit:false,is_local:false,artists:[{name:"Example"}],track_number:1,
    duration_ms:90001,genres:["one","two"],images:[],description:null,
    owner:{display_name:"Demo",id:"u"},tracks:{total:9},items:{total:5},
    public:null,collaborative:false,snapshot_id:"rev",album_type:"album",
    authors:[{name:"Writer"}],chapter_number:2,total_chapters:10,total_episodes:20,
    publisher:"Example",resume_point:{resume_position_ms:1500,fully_played:false},
    ...(kind==="track"?{album:item("album")} : {}),
    ...(kind==="episode"?{show:item("show")} : {}),
  };
  (client as any).request=async()=>raw;
  mappings.push({kind,raw,expected:await client.get(kind,"demo")});
}
console.log(JSON.stringify({examples,errors,mappings}));
