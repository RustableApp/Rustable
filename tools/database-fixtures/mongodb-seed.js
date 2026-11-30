// Runs only in the isolated initialization container, never against user databases.
const fixture = db.getSiblingDB("rustable_document_fixture");
fixture.createUser({user:"rustable_reader",pwd:"rustable-test-only",roles:[{role:"read",db:"rustable_document_fixture"}]});
fixture.events.insertMany(Array.from({length:503},(_,index)=>({
  _id:index,kind:"fixture",name:`Document ${index} · 日本 🦀`,
  amount:NumberDecimal("12345678901234567890.123456789"),
  nested:{active:true,tags:["one","two"],optional:null}
})));
fixture.createCollection("empty_collection");
