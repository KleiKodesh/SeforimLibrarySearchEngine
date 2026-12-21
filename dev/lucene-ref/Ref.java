// Pardes's IndependentSemanticSearch.search (no seeds, no onShort) on Lucene 10.5.2.
import java.io.*; import java.nio.*; import java.nio.file.*; import java.util.*;
import org.apache.lucene.document.IntPoint; import org.apache.lucene.document.Document; import org.apache.lucene.index.*; import org.apache.lucene.search.*;
import org.apache.lucene.store.FSDirectory; import org.apache.lucene.util.Bits;
public class Ref {
  static DirectoryReader reader; static IndexSearcher searcher;
  static byte[] quantize(float[] f){float m=0;for(float v:f){float a=Math.abs(v);if(a>m)m=a;}byte[] o=new byte[f.length];if(m==0)return o;
    for(int i=0;i<f.length;i++){int q=Math.round(f[i]*127f/m);o[i]=(byte)Math.max(-128,Math.min(127,q));}return o;}
  public static void main(String[] a) throws Exception {
    reader=DirectoryReader.open(FSDirectory.open(Paths.get(a[0]))); searcher=new IndexSearcher(reader);
    ByteBuffer b=ByteBuffer.wrap(Files.readAllBytes(Paths.get(a[1]))).order(ByteOrder.LITTLE_ENDIAN);
    int n=b.getInt(), dims=b.getInt(); int lim=Integer.parseInt(a[2]);
    List<Integer> large=new ArrayList<>(); for(int i=0;i<9000;i++) if(i%3==0) large.add(i);
    List<Integer> small=new ArrayList<>(); for(int i=100;i<120;i++) small.add(i);
    PrintWriter out=new PrintWriter(new BufferedWriter(new FileWriter(a[3])));
    long t0=System.nanoTime(); int searches=0;
    for(int qi=0;qi<Math.min(n,lim);qi++){ b.getLong(); float[] f=new float[dims]; for(int i=0;i<dims;i++) f[i]=b.getFloat();
      byte[] q=quantize(f);
      String[] modes={"all","base","large","small"};
      for(String m:modes){ List<Integer> books=m.equals("large")?large:m.equals("small")?small:null;
        List<String> fields=m.equals("base")?List.of("vec_base"):List.of("vec","vec_base");
        long[][] hits=search(q,150,fields,books); searches++;
        for(long[] h:hits) out.println(qi+" "+m+" "+h[0]+" "+Float.intBitsToFloat((int)h[1]));}}
    out.close(); System.err.println("avg ms "+(System.nanoTime()-t0)/1e6/searches);
  }
  static long[][] search(byte[] q,int k,List<String> fields,List<Integer> books) throws IOException {
    Query filter=books==null?null:IntPoint.newSetQuery("book_id",books);
    Weight fw=filter==null?null:searcher.createWeight(searcher.rewrite(filter),ScoreMode.COMPLETE_NO_SCORES,1f);
    HashMap<Integer,Float> map=new HashMap<>();
    for(String field:fields) for(ScoreDoc sd:searchField(field,q,k,fw)) map.merge(sd.doc,sd.score,Math::max);
    List<Map.Entry<Integer,Float>> e=new ArrayList<>(map.entrySet());
    e.sort((x,y)->Float.compare(y.getValue(),x.getValue()));
    StoredFields sf=reader.storedFields(); List<long[]> r=new ArrayList<>(); HashSet<Long> seen=new HashSet<>();
    for(int i=0;i<Math.min(k,e.size());i++){ Document d=sf.document(e.get(i).getKey(),Set.of("line_id"));
      if(seen.add(d.getField("line_id").numericValue().longValue())) r.add(new long[]{d.getField("line_id").numericValue().longValue(),Float.floatToIntBits(e.get(i).getValue())});}
    return r.toArray(new long[0][]);
  }
  static ScoreDoc[] searchField(String field,byte[] t,int k,Weight fw) throws IOException {
    if(fw!=null){ long vectors=0; for(LeafReaderContext l:reader.leaves()){ByteVectorValues v=l.reader().getByteVectorValues(field); if(v!=null) vectors+=v.size();}
      int limit=(int)Math.min(100_000L,vectors/8); if(filtered(field,fw,limit)<=limit) return exact(field,t,k,fw);}
    ScoreDoc[] w=walk(field,t,k,fw); if(w.length>=k) return w;
    return fw!=null?exact(field,t,k,fw):w;
  }
  static ScoreDoc[] walk(String field,byte[] t,int k,Weight fw) throws IOException {
    ArrayList<ScoreDoc> found=new ArrayList<>();
    for(LeafReaderContext leaf:reader.leaves()){ LeafReader lr=leaf.reader(); if(lr.getByteVectorValues(field)==null) continue;
      Bits live=lr.getLiveDocs();
      AcceptDocs acc=fw!=null?AcceptDocs.fromIteratorSupplier(()->{Scorer s=fw.scorer(leaf);return s==null?DocIdSetIterator.empty():s.iterator();},live,lr.maxDoc()):AcceptDocs.fromLiveDocs(live,lr.maxDoc());
      for(ScoreDoc d:lr.searchNearestVectors(field,t,k,acc,Integer.MAX_VALUE).scoreDocs) found.add(new ScoreDoc(leaf.docBase+d.doc,d.score));}
    found.sort((x,y)->Float.compare(y.score,x.score)); return found.subList(0,Math.min(k,found.size())).toArray(new ScoreDoc[0]);
  }
  static int filtered(String field,Weight fw,int limit) throws IOException { int c=0;
    for(LeafReaderContext l:reader.leaves()){ ByteVectorValues v=l.reader().getByteVectorValues(field); if(v==null) continue; Scorer s=fw.scorer(l); if(s==null) continue;
      DocIdSetIterator both=ConjunctionUtils.intersectIterators(List.of(s.iterator(),v.iterator()));
      while(both.nextDoc()!=DocIdSetIterator.NO_MORE_DOCS) if(++c>limit) return c;} return c; }
  static ScoreDoc[] exact(String field,byte[] t,int k,Weight fw) throws IOException {
    PriorityQueue<ScoreDoc> best=new PriorityQueue<>(k+1,Comparator.<ScoreDoc,Float>comparing(x->x.score).thenComparing((x,y)->Integer.compare(y.doc,x.doc)));
    for(LeafReaderContext l:reader.leaves()){ ByteVectorValues vv=l.reader().getByteVectorValues(field); if(vv==null) continue; VectorScorer sc=vv.scorer(t); Scorer s=fw.scorer(l); if(sc==null||s==null) continue;
      DocIdSetIterator both=ConjunctionUtils.intersectIterators(List.of(s.iterator(),sc.iterator()));
      for(int d=both.nextDoc();d!=DocIdSetIterator.NO_MORE_DOCS;d=both.nextDoc()){ float sco=sc.score();
        if(best.size()<k) best.add(new ScoreDoc(l.docBase+d,sco)); else if(sco>best.peek().score){best.poll();best.add(new ScoreDoc(l.docBase+d,sco));}}}
    ArrayList<ScoreDoc> l=new ArrayList<>(best); l.sort((x,y)->Float.compare(y.score,x.score)); return l.toArray(new ScoreDoc[0]);
  }
}
