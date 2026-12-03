#ifndef OCTARA_CURVE_EVAL
#define OCTARA_CURVE_EVAL

layout(buffer_reference,std430,buffer_reference_align=16) readonly buffer Bands { CurveBand item[]; };
layout(buffer_reference,std430,buffer_reference_align=16) readonly buffer Quadratics { QuadraticBezier item[]; };

// Root eligibility is classified strictly from shifted endpoint signs (Slug method)
// so adjoining curves sharing a vertex always agree on whether the ray crossed it,
// preventing single-scanline winding leaks at horizontal caps and tangent seams.
vec2 ray_contribution(float t,vec2 p0,vec2 a,vec2 b,float inverse_width,float sign_dir,bool text) {
    t=clamp(t,0.0,1.0);
    float x=((a.x*t-2.0*b.x)*t+p0.x)*inverse_width;
    float coverage=clamp(x+0.5,0.0,1.0);
    float weight=text ? 4.0*coverage*(1.0-coverage) : max(0.0,1.0-2.0*abs(x));
    return vec2(sign_dir*coverage,weight);
}

vec2 curve_ray(vec2 p,QuadraticBezier curve,float inverse_width,bool vertical,bool text) {
    vec2 s=v2(curve.start), c=v2(curve.control), e=v2(curve.end);
    if (vertical) { p=p.yx; s=s.yx; c=c.yx; e=e.yx; }
    vec2 p0=s-p, p1=c-p, p2=e-p;
    uint code=(p0.y>0.0?1u:0u)|(p1.y>0.0?2u:0u)|(p2.y>0.0?4u:0u);
    if (code==0u || code==7u) { return vec2(0); }
    bool use_t1=((0x2Eu>>code)&1u)!=0u;
    bool use_t2=((0x74u>>code)&1u)!=0u;

    vec2 a=p0-2.0*p1+p2;
    vec2 b=p0-p1;
    float discriminant=p1.y*p1.y-p0.y*p2.y;
    if (use_t1 && use_t2 && discriminant<=0.0) { return vec2(0); }
    float d=sqrt(max(discriminant,0.0));
    float t1, t2;
    if (abs(a.y)<=abs(b.y)*1.e-4) {
        t1=p0.y/(2.0*b.y);
        t2=t1;
    } else if (b.y>=0.0) {
        float q=b.y+d;
        t1=q>0.0 ? (p0.y/q) : 0.0;
        t2=q/a.y;
    } else {
        float q=b.y-d;
        t1=q/a.y;
        t2=p0.y/q;
    }

    vec2 result=vec2(0);
    if (use_t1) {
        vec2 first=ray_contribution(t1,p0,a,b,inverse_width,-1.0,text);
        result=vec2(result.x+first.x,max(result.y,first.y));
    }
    if (use_t2) {
        vec2 second=ray_contribution(t2,p0,a,b,inverse_width,1.0,text);
        result=vec2(result.x+second.x,max(result.y,second.y));
    }
    return result;
}

vec2 band_coverage(CurveTable table,vec4 rect,uint first,uint count,vec2 p,float pixel,bool vertical,bool text) {
    uint axis=vertical ? 0u : 1u;
    uint ray=1u-axis;
    if (p[axis]<rect[axis] || p[axis]>rect[axis+2u]) { return vec2(0); }
    float ratio=(p[axis]-rect[axis])/max(rect[axis+2u]-rect[axis],1.e-9);
    uint index=first+(vertical?count:0u)+min(uint(ratio*float(count)),count-1u);
    CurveBand band=Bands(table.bands_ptr).item[index];
    Words indices=Words(table.indices_ptr);
    Quadratics curves=Quadratics(table.curves_ptr);
    float inverse_width=1.0/max(pixel,1.e-8);
    vec2 result=vec2(0);
    for(uint i=0u;i<band.index_count;++i) {
        QuadraticBezier curve=curves.item[indices.item[band.first_index+i]];
        if (max(max(curve.start[ray],curve.control[ray]),curve.end[ray])<p[ray]-pixel*0.5) { break; }
        vec2 value=curve_ray(p,curve,inverse_width,vertical,text);
        result=vec2(result.x+value.x,max(result.y,value.y));
    }
    return result;
}

float fill_coverage(float winding,bool even_odd) {
    return even_odd ? 1.0-abs(1.0-mod(abs(winding),2.0)) : clamp(abs(winding),0.0,1.0);
}
float curve_coverage(CurveTable table,vec4 rect,uint first,uint count,uint flags,vec2 p,vec2 pixel,bool text) {
    if (count==0u) { return 0.0; }
    vec2 x=band_coverage(table,rect,first,count,p,pixel.x,false,text);
    vec2 y=band_coverage(table,rect,first,count,p,pixel.y,true,text);
    bool even_odd=(flags&1u)!=0u;
    vec2 amounts=vec2(fill_coverage(x.x,even_odd),fill_coverage(y.x,even_odd));
    vec2 weights=vec2(x.y,y.y);
    float weight=weights.x+weights.y;
    if (text) {
        return weight>1.e-5 ? dot(amounts,weights)/weight : 0.5*(amounts.x+amounts.y);
    }
    return max(min(amounts.x,amounts.y),dot(amounts,weights)/max(weight,1.e-6));
}

#endif
